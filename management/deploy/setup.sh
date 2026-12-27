#!/usr/bin/env bash
# Prepares the folder of a new ProteoDesk server: the Compose files, the settings, the secrets and the certificate.
# It starts nothing. An installation that is there already stays as it is.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

usage() {
    cat >&2 <<END
usage: setup.sh --address NAME --certificate FILE --certificate-key FILE [--proxy-port PORT] [--installation FOLDER] [--images FILE]

  --address          name or IPv4 address under which browsers and devices reach this server, in lower case, without https://
  --certificate      certificate for this address with its intermediate certificates, as PEM
  --certificate-key  private key of the certificate, as PEM without a password
  --proxy-port       only behind a proxy on this computer that has port 443: the port of 127.0.0.1 where it finds the console
  --installation     folder of the server, $DEFAULT_INSTALLATION if not given
  --images           names of the images, the file of build-images.sh if not given
END
    exit 2
}

address='' certificate='' certificate_key='' proxy_port='' installation=$DEFAULT_INSTALLATION images=$here/target/images.env
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || usage
    case $1 in
    --address) address=$2 ;;
    --certificate) certificate=$2 ;;
    --certificate-key) certificate_key=$2 ;;
    --proxy-port) proxy_port=$2 ;;
    --installation) installation=$2 ;;
    --images) images=$2 ;;
    *) usage ;;
    esac
    shift 2
done
[ -n "$address" ] && [ -n "$certificate" ] && [ -n "$certificate_key" ] || usage
[[ $address =~ ^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$ ]] || fail "$address is not a name in lower case without https://, port and path"
if [ -n "$proxy_port" ]; then
    [[ $proxy_port =~ ^[1-9][0-9]{0,4}$ ]] && [ "$proxy_port" -le 65535 ] || fail "$proxy_port is not a port"
    [[ ! $proxy_port =~ ^2111[567]$ ]] || fail "the port $proxy_port belongs to hbbs or hbbr. Take another one for the proxy"
fi
need_root
umask 077
installation=$(realpath -m "$installation")

# .env is written last, so it is only there when everything else is.
if [ -e "$installation/.env" ]; then
    for name in "${PARTS[@]}" "$SEALING_KEY" keys/server.crt keys/server.key; do
        [ -e "$installation/$name" ] || fail "$installation is set up, but $name is missing. Restore it from a backup. Nothing was changed"
    done
    known=$(setting PROTEODESK_ADDRESS "$installation/.env")
    [ "$known" = "$address" ] || fail "$installation is set up for the address $known. Nothing was changed"
    known=$(setting PROTEODESK_PROXY_PORT "$installation/.env")
    [ "$known" = "$proxy_port" ] || fail "$installation is set up with the proxy port ${known:-(none)}. Nothing was changed"
    echo "$installation is set up already. Nothing was changed."
    exit 0
fi

for file in "$certificate" "$certificate_key"; do
    [ -r "$file" ] || fail "cannot read $file"
done
[ -r "$images" ] || fail "cannot read $images. Run build-images.sh first"
management=$(setting PROTEODESK_MANAGEMENT_IMAGE "$images")
docker image inspect "$management" >/dev/null || fail "the image $management is not on this computer. Run build-images.sh first"
# With a new password the service could not open the database that is there.
if [ -n "$(docker volume ls --quiet --filter "label=com.docker.compose.project=$PROJECT")" ]; then
    fail "there is a database of an earlier installation, but no $installation/.env. Restore the installation from a backup, or remove the volume ${PROJECT}_database if nobody needs its data"
fi

random() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }
# Takes the content from the input. A file that is there stays, and a new one is there only when it is complete.
place() { # name, owner, mode
    local file=$installation/$1
    [ ! -e "$file" ] || return 0
    cat >"$file.new"
    chown "$2:$2" "$file.new"
    chmod "$3" "$file.new"
    mv "$file.new" "$file"
}
folder() { # name, owner, mode
    [ -d "$installation/$1" ] || install -d -o "$2" -g "$2" -m "$3" "$installation/$1"
}
# The parent folders are not ours, so they get the usual rights.
(umask 022 && mkdir -p "$installation")
folder keys 0 700
folder data "$SERVERS_USER" 700
# For the packages of client updates. The root of trust is in it too, so the service must not be its owner.
folder updates 0 755
place compose.yaml 0 644 <"$here/compose.yaml"
place start.yaml 0 644 <"$here/start.yaml"
place images.env 0 644 <"$images"
place keys/server.crt "$CONSOLE_USER" 400 <"$certificate"
place keys/server.key "$CONSOLE_USER" 400 <"$certificate_key"
if [ ! -e "$installation/$SEALING_KEY" ]; then
    sealing_key=$(docker run --rm --network none "$management" secrets-key)
    place "$SEALING_KEY" "$MANAGEMENT_USER" 400 <<<"$sealing_key"
fi
database_password=$(random)
service_secret=$(random)
place .env 0 600 <<END
# Settings of this server. This file holds secrets, so only root may read it.
COMPOSE_FILE=start.yaml
PROTEODESK_ADDRESS=$address
PROTEODESK_DATABASE_PASSWORD=$database_password
PROTEODESK_SERVICE_SECRET=$service_secret
PROTEODESK_PROXY_PORT=$proxy_port
END
echo "$installation is ready. Check it with preflight.sh, then start it there with: docker compose up -d"
