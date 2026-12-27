#!/usr/bin/env bash
# Checks whether this computer can run the ProteoDesk server that setup.sh prepared. It names every problem that it
# finds, ends with an exit code other than 0 when there is one, and changes nothing.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

# restore.sh needs "docker compose config --no-env-resolution", which is new in this version.
COMPOSE_MINIMUM=2.35.0
FREE_GIB=5
# As in compose.yaml. The console has this one, or the one that setup.sh got for a proxy.
CONSOLE_PORT=443
# hbbs and hbbr.
PORTS=(21115/tcp 21116/tcp 21116/udp 21117/tcp)
# As in compose.yaml: the first three parts of the network of the server.
SUBNET=172.31.253
# An address of these is only good in its own network, so it has to be one of this computer.
PRIVATE='^(10\.|172\.(1[6-9]|2[0-9]|3[01])\.|192\.168\.)[0-9.]+$'

usage() {
    echo "usage: preflight.sh [--installation FOLDER], which is $DEFAULT_INSTALLATION if not given" >&2
    exit 2
}

installation=$DEFAULT_INSTALLATION
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] && [ "$1" = --installation ] || usage
    installation=$2
    shift 2
done
need_root
for program in docker openssl ss ip; do
    command -v "$program" >/dev/null || fail "the program $program is missing"
done
[ -f "$installation/.env" ] || fail "there is no server in $installation. Run setup.sh first"

problems=0
problem() { # check, message
    echo "problem: $1: $2" >&2
    problems=$((problems + 1))
}

compose_version() {
    local version
    if ! version=$(docker compose version --short 2>/dev/null); then
        problem Compose 'Docker Compose is not installed. Install the Compose plugin of Docker'
        return
    fi
    version=${version#v}
    [ "$(printf '%s\n' "$COMPOSE_MINIMUM" "$version" | sort -V | head -1)" = "$COMPOSE_MINIMUM" ] ||
        problem Compose "Docker Compose is version $version, but the server needs $COMPOSE_MINIMUM or later"
}

ports() {
    local port number protocol own user console
    console=$(setting PROTEODESK_PROXY_PORT "$installation/.env")
    # This server itself may use them already. Docker says it as "8443/tcp":[{"HostIp":"","HostPort":"443"}].
    own=$(docker ps --quiet --filter "label=com.docker.compose.project=$PROJECT" | xargs --no-run-if-empty docker inspect --format '{{json .HostConfig.PortBindings}}')
    for port in "${console:-$CONSOLE_PORT}/tcp" "${PORTS[@]}"; do
        number=${port%/*} protocol=${port#*/}
        ! grep -qE "/$protocol\":\[\{\"HostIp\":\"[^\"]*\",\"HostPort\":\"$number\"" <<<"$own" || continue
        user=$(ss --no-header --listening --numeric --processes "--$protocol" "sport = :$number")
        [ -z "$user" ] || problem ports "another program uses port $port. Stop it: $user"
    done
}

address() {
    local address
    address=$(setting PROTEODESK_ADDRESS "$installation/.env")
    [[ $address =~ $PRIVATE ]] || return 0
    [ -n "$(ip -4 -oneline address show to "$address/32")" ] ||
        problem address "$address is not an address of this computer. It has: $(ip -4 -brief address show scope global | awk '{ print $1, $3 }' | paste -sd ',')"
}

network() {
    local subnet own='' name routes
    subnet=$(setting PROTEODESK_SUBNET "$installation/.env")
    subnet=${subnet:-$SUBNET}.0/24
    # Docker names the interface of a network after its ID. This server itself may use the addresses already.
    for name in $(docker network ls --quiet --filter "label=com.docker.compose.project=$PROJECT"); do
        own+="|br-$name"
    done
    # Networks inside of this one, and larger ones that this computer itself is in. A route to a larger network behind a
    # router, as of a VPN, does no harm: the smaller network goes first.
    routes=$({
        ip -4 route show to root "$subnet"
        ip -4 route show proto kernel scope link to match "$subnet"
    } | sort --unique | grep -vE " dev (none$own) " | paste -sd ';' || true)
    [ -z "$routes" ] ||
        problem network "another network uses addresses of $subnet: $routes. Set PROTEODESK_SUBNET in $installation/.env, see README.md"
}

storage() {
    local folder free
    for folder in "$installation" "$(docker info --format '{{.DockerRootDir}}')"; do
        free=$(df --output=avail --block-size=1M "$folder" | tail -1)
        [ "$free" -ge $((FREE_GIB * 1024)) ] ||
            problem storage "$folder has $((free)) MiB of free space, but the server needs $((FREE_GIB * 1024)) MiB"
    done
}

certificate() {
    local address file=$installation/keys/server.crt key=$installation/keys/server.key check=-checkhost public
    address=$(setting PROTEODESK_ADDRESS "$installation/.env")
    if ! public=$(openssl x509 -in "$file" -noout -pubkey 2>/dev/null); then
        problem certificate "$file is missing or is not a certificate as PEM"
        return
    fi
    # The empty password stops openssl from asking for one.
    [ "$(openssl pkey -in "$key" -passin pass: -pubout 2>/dev/null)" = "$public" ] ||
        problem certificate "$key is missing, has a password or does not belong to $file"
    openssl x509 -in "$file" -noout -checkend 0 >/dev/null ||
        problem certificate "$file is no longer valid: $(openssl x509 -in "$file" -noout -enddate)"
    [[ ! $address =~ ^[0-9.]+$ ]] || check=-checkip
    # openssl says it only in words.
    openssl x509 -in "$file" -noout "$check" "$address" | grep -q 'does match' ||
        problem certificate "$file is not for the address $address"
}

permission() { # file or folder, user, modes
    local path=$installation/$1 user mode
    if [ ! -e "$path" ]; then
        problem permissions "$path is missing"
        return
    fi
    read -r user mode < <(stat -c '%u %a' "$path")
    [ "$user" = "$2" ] || problem permissions "$path belongs to the user $user. Run: chown $2:$2 $path"
    [[ $mode =~ ^($3)$ ]] || problem permissions "$path has the mode $mode. Run: chmod ${3%%|*} $path"
}
permissions() {
    permission .env 0 600
    permission keys 0 700
    permission "$SEALING_KEY" "$MANAGEMENT_USER" '400|600'
    permission keys/server.crt "$CONSOLE_USER" '400|600|444|644'
    permission keys/server.key "$CONSOLE_USER" '400|600'
    permission data "$SERVERS_USER" 700
    # hbbs makes it at the first start.
    [ ! -e "$installation/data/$SERVER_KEY" ] || permission "data/$SERVER_KEY" "$SERVERS_USER" 600
}

images() {
    local name image
    for name in HBBS HBBR MANAGEMENT CONSOLE; do
        image=$(setting "PROTEODESK_${name}_IMAGE" "$installation/images.env")
        docker image inspect "$image" >/dev/null 2>&1 ||
            problem images "the image ${image:-of $name} is not on this computer. Run build-images.sh"
    done
}

docker info >/dev/null || fail 'Docker does not answer. Start it first'
compose_version
ports
address
network
storage
certificate
permissions
images
[ "$problems" = 0 ] || fail "problems found: $problems. Nothing was changed"
echo 'Everything is ready. Start the server with: docker compose up -d'
