#!/usr/bin/env bash
# Breaks each thing that management/deploy/preflight.sh checks and expects that it says so, once for each problem.
# Usage: sudo preflight.sh INSTALLATION   The installation is set up and does not run. The tests use a copy of it.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
preflight=$here/../../deploy/preflight.sh
setup=$here/../../deploy/setup.sh
original=${1:?installation}
work=$(mktemp -d)
copy=$work/copy
helper=''
BRIDGE=pd-preflight
finish() {
    [ -z "$helper" ] || kill "$helper"
    ip link delete "$BRIDGE" 2>/dev/null || true
    ! mountpoint -q "$work/small" || umount "$work/small"
    rm -rf "${work:?}"
}
trap finish EXIT

count=0
passed() {
    count=$((count + 1))
    echo "ok   $1"
}
wrong() {
    echo "FAIL $1" >&2
    exit 1
}
fresh() {
    rm -rf "${copy:?}"
    cp -a "$original" "$copy"
}
# The command must fail with exactly one problem, and with this text.
refused() { # name, text, command...
    local name=$1 text=$2 output
    shift 2
    if output=$("$@" 2>&1); then wrong "$name: preflight.sh found no problem"; fi
    printf '     %s\n' "${output//$'\n'/$'\n'     }"
    grep -qF -- "$text" <<<"$output" || wrong "$name: the message is missing: $text"
    [ "$(grep -c '^problem: ' <<<"$output")" -le 1 ] || wrong "$name: more than one problem"
    passed "$name"
}
check() { "$preflight" --installation "$copy"; }
snapshot() {
    find "$original" -printf '%p %m %U:%G %s %T@\n' | sort
    find "$original" -type f -exec sha256sum {} + | sort
    docker ps --all --quiet
    docker volume ls --quiet
    docker network ls --quiet
}

before=$(snapshot)
"$preflight" --installation "$original"
passed 'a good installation has no problem'
[ "$(snapshot)" = "$before" ] || wrong 'preflight.sh changed something'
passed 'preflight.sh changes nothing'

mkdir "$work/bin"
cat >"$work/bin/docker" <<END
#!/bin/sh
if [ "\$1 \$2" = 'compose version' ]; then echo 2.34.0; else exec $(command -v docker) "\$@"; fi
END
chmod +x "$work/bin/docker"
fresh
refused 'an old Compose' 'Docker Compose is version 2.34.0' env "PATH=$work/bin:$PATH" "$preflight" --installation "$copy"

listen() { # SOCK_STREAM or SOCK_DGRAM, port
    python3 -c '
import socket, sys, time
server = socket.socket(socket.AF_INET, getattr(socket, sys.argv[1]))
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("0.0.0.0", int(sys.argv[2])))
if sys.argv[1] == "SOCK_STREAM":
    server.listen()
print("ready", flush=True)
time.sleep(600)' "$1" "$2" >"$work/listening" &
    helper=$!
    until grep -q ready "$work/listening"; do
        kill -0 "$helper" || wrong "nothing can listen on port $2"
        sleep 0.2
    done
}
taken() { # port/protocol
    local kind=SOCK_STREAM
    [ "${1#*/}" = tcp ] || kind=SOCK_DGRAM
    listen "$kind" "${1%/*}"
    refused "port $1 is taken" "another program uses port $1" check
    free
}
free() {
    kill "$helper"
    wait "$helper" || true
    helper=''
}
for port in 443/tcp 21115/tcp 21116/tcp 21116/udp 21117/tcp; do
    taken "$port"
done
sed -i 's/^PROTEODESK_PROXY_PORT=.*/PROTEODESK_PROXY_PORT=8443/' "$copy/.env"
listen SOCK_STREAM 443
check
passed 'behind a proxy port 443 may be taken'
free
taken 8443/tcp
again=(--certificate none --certificate-key none --installation "$original")
refused 'another proxy port' 'is set up with the proxy port (none)' "$setup" --address desk.example.com --proxy-port 8443 "${again[@]}"
for port in 0 65536 127.0.0.1:8443; do
    refused "the proxy port $port" "$port is not a port" "$setup" --address desk.example.com --proxy-port "$port" "${again[@]}"
done

for port in 21115 21116 21117; do
    refused "the proxy port $port" "the port $port belongs to hbbs or hbbr" "$setup" --address desk.example.com --proxy-port "$port" "${again[@]}"
done

fresh
for other in 172.31.253.9/24 172.31.253.129/28 172.31.0.1/16; do
    ip link add "$BRIDGE" type bridge
    ip address add "$other" dev "$BRIDGE"
    ip link set "$BRIDGE" up
    refused "another network with $other" 'another network uses addresses of 172.31.253.0/24' check
    echo 'PROTEODESK_SUBNET=172.30.200' >>"$copy/.env"
    check
    passed "another network with $other and an own one for the server"
    fresh
    ip link delete "$BRIDGE"
done
ip link add "$BRIDGE" type bridge
ip address add 192.0.2.1/24 dev "$BRIDGE"
ip link set "$BRIDGE" up
ip route add 172.16.0.0/12 via 192.0.2.2
check
passed 'a route to a larger network does no harm'
ip link delete "$BRIDGE"

mkdir "$work/small"
mount -t tmpfs -o size=64m tmpfs "$work/small"
cp -a "$original" "$work/small/copy"
refused 'too little storage' 'MiB of free space, but the server needs' "$preflight" --installation "$work/small/copy"

certificate() { # days, DNS:name or IP:address: a new certificate for the copy, with its key. With -1 day it ended yesterday.
    openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=test -addext "subjectAltName=$2" \
        -keyout "$work/new.key" -out "$work/new.csr"
    openssl x509 -req -in "$work/new.csr" -signkey "$work/new.key" -days "$1" -copy_extensions copy -out "$work/new.crt"
    # Into the files that are there, so that their owners and modes stay.
    cat "$work/new.key" >"$copy/keys/server.key"
    cat "$work/new.crt" >"$copy/keys/server.crt"
}
fresh
certificate 1 DNS:desk.example.com
check
passed 'another good certificate has no problem'
certificate -1 DNS:desk.example.com
refused 'an old certificate' 'server.crt is no longer valid' check
certificate 1 DNS:other.example.com
refused 'a certificate for another name' 'server.crt is not for the address desk.example.com' check
address() { sed -i "s/^PROTEODESK_ADDRESS=.*/PROTEODESK_ADDRESS=$1/" "$copy/.env"; }
own=$(docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}')
address "$own"
certificate 1 "IP:$own"
check
passed 'an address of this computer has no problem'
certificate 1 "DNS:$own"
refused 'an address as the name in a certificate' "server.crt is not for the address $own" check
# For documentation only, so no computer has it.
address 192.0.2.10
certificate 1 IP:192.0.2.10
check
passed 'a public address may belong to a router'
address 192.168.254.253
certificate 1 IP:192.168.254.253
refused 'a private address of another computer' '192.168.254.253 is not an address of this computer' check
fresh
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 >"$copy/keys/server.key"
refused 'the key of another certificate' 'does not belong to' check
fresh
echo nothing >"$copy/keys/server.crt"
refused 'a file that is no certificate' 'server.crt is missing or is not a certificate as PEM' check

fresh
chmod 644 "$copy/keys/server.key"
refused 'a private key that everybody may read' 'server.key has the mode 644' check
fresh
chown 0:0 "$copy/data"
refused 'a folder of the wrong user' 'data belongs to the user 0' check
fresh
rm -r "$copy/data"
refused 'a missing folder' 'data is missing' check
refused 'a user who is not root' 'run this as root' sudo -u "${SUDO_USER:?}" "$preflight" --installation "$original"

fresh
sed -i 's/^PROTEODESK_HBBR_IMAGE=.*/PROTEODESK_HBBR_IMAGE=proteodesk-hbbr:missing/' "$copy/images.env"
refused 'a missing image' 'the image proteodesk-hbbr:missing is not on this computer' check
refused 'no installation' 'Run setup.sh first' "$preflight" --installation "$work"

[ "$(snapshot)" = "$before" ] || wrong 'the installation is not as before'
echo "$count checks passed"
