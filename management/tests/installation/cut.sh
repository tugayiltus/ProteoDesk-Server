#!/usr/bin/env bash
# Cuts Docker and all containers of this computer off from the internet. The computer itself keeps it.
# Usage: sudo cut.sh open | cut | prove IMAGE
#   open   the internet is there for Docker and for a container, so that "prove" can mean something
#   cut    takes it away until the next start of the computer. It starts Docker anew
#   prove  both can no longer reach it
# IMAGE is any image with bash that is on this computer.
set -euo pipefail
# Any small image, by its digest. Docker fetches it only for this.
REMOTE=$(sed -n 's/^ *image: \(postgres:.*@sha256:[0-9a-f]*\)$/\1/p' "$(dirname "${BASH_SOURCE[0]}")/../../deploy/compose.yaml")
OUTSIDE=1.1.1.1/443

pull() { timeout 300 docker pull --quiet "$REMOTE"; }
from_container() { # image
    docker run --rm --entrypoint timeout "$1" 10 bash -c "exec 3<>/dev/tcp/$OUTSIDE"
}

case ${1:-} in
open)
    pull
    from_container "${2:?image}"
    echo 'Docker and a container reach the internet'
    ;;
cut)
    # Docker still reaches this computer and the networks of its containers.
    mkdir -p /run/systemd/system/docker.service.d
    cat >/run/systemd/system/docker.service.d/cut.conf <<'END'
[Service]
IPAddressDeny=any
IPAddressAllow=localhost 172.16.0.0/12 192.168.0.0/16
END
    systemctl daemon-reload
    systemctl restart docker
    interface=$(ip -4 route show default | awk '{ print $5; exit }')
    iptables --insert DOCKER-USER --out-interface "${interface:?}" --jump REJECT
    ;;
prove)
    # The image must work here, or the failure below would prove nothing.
    docker run --rm --entrypoint timeout "${2:?image}" 10 bash -c 'echo a container runs'
    if docker image inspect "$REMOTE" >/dev/null 2>&1; then
        echo "FAIL $REMOTE is still here, so a pull would prove nothing" >&2
        exit 1
    fi
    if pull; then
        echo 'FAIL Docker still reaches the registry' >&2
        exit 1
    fi
    if from_container "$2"; then
        echo 'FAIL a container still reaches the internet' >&2
        exit 1
    fi
    echo 'Neither Docker nor a container reaches the internet'
    ;;
*)
    echo 'usage: cut.sh open | cut | prove IMAGE' >&2
    exit 2
    ;;
esac
