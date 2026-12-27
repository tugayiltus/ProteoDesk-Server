#!/usr/bin/env bash
# Manage the disposable laboratory. Usage: lab.sh client | up | built [client | client-previous] | logs <folder> | down | ps
# client: builds only the image of the stock client, for the processor of this computer.
# built: puts a client from build-client.sh on the target. Run after up.
# logs: copies the logs of all containers and of both clients to the folder.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
CONTEXT="$LAB/target/context"
ARCHITECTURE=$(docker version --format '{{.Server.Arch}}')
case $ARCHITECTURE in
  arm64) PACKAGE=rustdesk-1.5.5-aarch64.deb CLIENT_SHA256=3d9e5f106b7844a306f6b7041075c47510693b62b3aff3b37d69edb99e5d2520 ;;
  amd64) PACKAGE=rustdesk-1.5.5-x86_64.deb CLIENT_SHA256=351ad84e10042e061170287ef5332c9fd8d2c8a41596441ea1fefbc452f4f26f ;;
  *) echo "there is no client package for $ARCHITECTURE" >&2; exit 64 ;;
esac
IMAGE=proteodesk-lab-client:1.5.5
compose() { docker compose -f "$LAB/compose.yaml" "$@"; }

build_client() {
  mkdir -p "$CONTEXT"
  [ -s "$CONTEXT/$PACKAGE" ] || curl -fsSL --retry 3 -o "$CONTEXT/$PACKAGE" "https://github.com/rustdesk/rustdesk/releases/download/1.5.5/$PACKAGE"
  printf '%s  %s\n' "$CLIENT_SHA256" "$CONTEXT/$PACKAGE" | sha256sum -c - >&2
  cp "$LAB/client.Dockerfile" "$LAB/client-entrypoint.sh" "$CONTEXT/"
  docker build -q -t "$IMAGE" --build-arg "PACKAGE=$PACKAGE" --build-arg "CLIENT_SHA256=$CLIENT_SHA256" -f "$CONTEXT/client.Dockerfile" "$CONTEXT"
}

case "${1:-}" in
  client) build_client ;;
  up)
    build_client
    compose up -d --no-build
    ;;
  built)
    built="$LAB/target/${2:-client}"
    program=proteodesk
    [ "${2:-client}" != client-previous ] || program=rustdesk
    docker build -q -t proteodesk-lab-client-built --build-arg "PROGRAM=$program" -f "$LAB/client-built.Dockerfile" "$built"
    echo "the target gets the client $(cat "$built/commit")"
    compose -f "$LAB/built.yaml" up -d --no-build target
    ;;
  logs)
    mkdir -p "${2:?folder}"
    compose logs --no-color --timestamps >"$2/containers.log"
    for client in target controller; do
      compose cp "$client:/root/.local/share/logs" "$2/$client"
    done
    ;;
  down) compose down --volumes --remove-orphans ;;
  ps) compose ps -a --format '{{.Service}} {{.State}} {{.Status}}' ;;
  *) echo "usage: lab.sh client | up | built [client | client-previous] | logs <folder> | down | ps" >&2; exit 64 ;;
esac
