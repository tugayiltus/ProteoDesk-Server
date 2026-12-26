#!/usr/bin/env bash
# Manage the disposable laboratory. Usage: lab.sh up | built [client | client-previous] | logs <folder> | down | ps
# built: puts a client from build-client.sh on the target. Run after up.
# logs: copies the logs of all containers and of both clients to the folder.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
CONTEXT="$LAB/target/context"
PACKAGE=rustdesk-1.5.5-aarch64.deb
IMAGE=proteodesk-lab-client:1.5.5
compose() { docker compose -f "$LAB/compose.yaml" "$@"; }

case "${1:-}" in
  up)
    mkdir -p "$CONTEXT"
    # client.Dockerfile checks the checksum of the package.
    [ -s "$CONTEXT/$PACKAGE" ] || curl -fsSL --retry 3 -o "$CONTEXT/$PACKAGE" "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/$PACKAGE"
    cp "$LAB/client.Dockerfile" "$LAB/client-entrypoint.sh" "$CONTEXT/"
    docker build -q -t "$IMAGE" -f "$CONTEXT/client.Dockerfile" "$CONTEXT"
    compose up -d --no-build
    ;;
  built)
    built="$LAB/target/${2:-client}"
    docker build -q -t proteodesk-lab-client-built -f "$LAB/client-built.Dockerfile" "$built"
    echo "the target gets the client $(cat "$built/commit")"
    compose -f "$LAB/built.yaml" up -d --no-build target
    ;;
  logs)
    mkdir -p "${2:?folder}"
    compose logs --no-color --timestamps >"$2/containers.log"
    for client in target controller; do
      compose cp "$client:/root/.local/share/logs/RustDesk" "$2/$client"
    done
    ;;
  down) compose down --volumes --remove-orphans ;;
  ps) compose ps -a --format '{{.Service}} {{.State}} {{.Status}}' ;;
  *) echo "usage: lab.sh up | built [client | client-previous] | logs <folder> | down | ps" >&2; exit 64 ;;
esac
