#!/usr/bin/env bash
# Starts what is measured in containers of this machine, runs the program against it, and removes it again.
# Usage: start.sh service|relay BINARIES REPORT [FAULT]. BINARIES holds proteodesk-load, proteodesk-management and hbbr.
# LOAD_SECONDS is the length of one measurement.
set -euo pipefail
kind="$1" binaries="$(realpath "$2")" report="$3"
shift 3
postgres=postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325
system=ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09
service=proteodesk-load-service database=proteodesk-load-database relay=proteodesk-load-relay
stop() {
  for name in "$service" "$database" "$relay"; do
    docker logs "$name" >"$report.$name.log" 2>&1 || rm -f "$report.$name.log"
    docker rm -fv "$name" >/dev/null 2>&1 || true
  done
}
trap stop EXIT
# Each request is a connection of its own.
ulimit -n 65536

if [ "$kind" = relay ]; then
  export LOAD_RELAY_KEY="synthetic relay key"
  docker run -d --name "$relay" -v "$binaries/hbbr:/hbbr:ro" "$system" /hbbr -k "$LOAD_RELAY_KEY" >/dev/null
  # Not through a published port, whose proxy would be measured too. hbbr also takes connections from loopback as commands.
  address="$(docker inspect -f '{{.NetworkSettings.Networks.bridge.IPAddress}}' "$relay")"
  export LOAD_RELAY="$address:21117"
  for _ in $(seq 1 60); do (exec 3<>"/dev/tcp/$address/21117") 2>/dev/null && break; sleep 0.25; done
else
  # The database keeps its safe defaults, so that each commit waits for the disk as in production.
  docker run -d --name "$database" --network host -e POSTGRES_PASSWORD=synthetic "$postgres" \
    -c listen_addresses=127.0.0.1 -c shared_preload_libraries=pg_stat_statements >/dev/null
  for _ in $(seq 1 120); do docker exec "$database" pg_isready -qh 127.0.0.1 -U postgres && break; sleep 0.5; done
  export DATABASE_URL=postgres://postgres:synthetic@127.0.0.1:5432/postgres
  export PROTEODESK_LISTEN=127.0.0.1:21114 LOAD_HOST=127.0.0.1:21114
  # Without a public address the service takes no proofs from devices.
  export PROTEODESK_PUBLIC_ADDRESS=https://desk.example.test
  export PROTEODESK_SERVICE_SECRET="synthetic service secret, only for tests"
  SETUP_CODE="$("$binaries/proteodesk-management" setup-code)"
  export SETUP_CODE
  # The system image has no certificates, which the service loads for its outgoing connections.
  docker run -d --name "$service" --network host -v "$binaries/proteodesk-management:/service:ro" -v /etc/ssl/certs:/etc/ssl/certs:ro \
    -e DATABASE_URL -e PROTEODESK_LISTEN -e PROTEODESK_PUBLIC_ADDRESS -e PROTEODESK_SERVICE_SECRET "$system" /service serve >/dev/null
fi
"$binaries/proteodesk-load" "$kind" "$report" "$@"
