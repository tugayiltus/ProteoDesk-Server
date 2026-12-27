#!/usr/bin/env bash
# Connect the running laboratory to the real management service, with the accounts of the contract seed, until interrupted.
# Usage: management.sh [command]   With a command, runs it and stops afterwards.
# Caddy answers as "api" on the internal laboratory network: http on 21114 for the stock clients, and on 21115 https,
# which a device needs to prove itself. Run after lab.sh up and configure.sh.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
if [ -z "${API_URL:-}" ]; then
  export PROTEODESK_TRUSTED_PROXY=127.0.0.1 PROTEODESK_PUBLIC_ADDRESS=https://api:21115
  exec "$LAB/../../tools/with-service.sh" "$LAB/management.sh" "$@"
fi
python3 "$LAB/../seed.py" "$API_URL" "$SETUP_CODE" | docker exec -i "$POSTGRES_CONTAINER" psql -qv ON_ERROR_STOP=1 -U postgres
port="${API_URL##*:}" service="host.docker.internal:${API_URL##*:}"
proxy="" forwarder="" options=()
trap '[ -z "$proxy" ] || docker rm -f "$proxy" >/dev/null; [ -z "$forwarder" ] || kill "$forwarder"' EXIT
if [ "$(uname)" = Linux ]; then
  # Docker Desktop leads host.docker.internal to the loopback address of the computer, Docker Engine to the address of
  # its bridge. The service listens on the loopback address only, so a forwarder of the laboratory takes the bridge.
  bridge="$(docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}')"
  python3 "$LAB/forward.py" "$bridge" "$port" &
  forwarder=$!
  options=(--add-host "host.docker.internal:$bridge")
fi
proxy="$(docker run -d --rm ${options[@]+"${options[@]}"} -e "SITES=http://:21114 {
  reverse_proxy $service
}
https://api:21115 {
  tls internal
  reverse_proxy $service
}" caddy:2-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0 sh -c 'printf "%s\n" "$SITES" > /etc/caddy/Caddyfile && exec caddy run --config /etc/caddy/Caddyfile')"
docker network connect --alias api proteodesk-lab_lab "$proxy"
health() { docker exec "$proxy" wget -qO /dev/null http://127.0.0.1:21114/admin/v1/health; }
for _ in $(seq 1 30); do health 2>/dev/null && break; sleep 1; done
health || { echo "the service does not answer through the proxy" >&2; exit 1; }
for client in target controller; do
  docker compose -f "$LAB/compose.yaml" exec -T "$client" lab-client --option api-server http://api:21114
done
echo "ready postgres=$POSTGRES_CONTAINER proxy=$proxy"
export LAB_PROXY="$proxy"
if [ $# -gt 0 ]; then "$@"; exit; fi
while sleep 5; do :; done
