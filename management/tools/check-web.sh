#!/usr/bin/env bash
# Format, lint, type check, build and audit the console, then test it in real browsers through Caddy.
# Usage: check-web.sh [playwright arguments]
set -euo pipefail
TOOLS="$(cd "$(dirname "$0")" && pwd)"
cd "$TOOLS/../web"
export PLAYWRIGHT_BROWSERS_PATH=0 # Inside node_modules, away from the browsers of other projects.
if [ "${1:-}" != --browsers ]; then
  [ -d node_modules ] || npm ci
  # A fresh CI machine also needs the system libraries of the browsers. Elsewhere that would ask for the root password.
  npx playwright install ${CI:+--with-deps} --only-shell chromium webkit
  npm run types
  npm run format & checks=($!)
  npm run lint & checks+=($!)
  npm run build & checks+=($!)
  npm audit & checks+=($!)
  for check in "${checks[@]}"; do wait "$check"; done
  # The service has to know the address of the console, because sign-in providers send the browser back to it.
  port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
  export PROTEODESK_PUBLIC_ADDRESS="https://localhost:$port"
  exec "$TOOLS/with-service.sh" "$TOOLS/check-web.sh" --browsers "$@"
fi
shift
CONSOLE_URL="$PROTEODESK_PUBLIC_ADDRESS"
export CONSOLE_URL
if [ "$(uname)" = Linux ] && [ "$(docker info --format '{{.OperatingSystem}}')" != "Docker Desktop" ]; then
  # Containers of Docker Engine cannot reach 127.0.0.1 of the host, where the service listens. So Caddy joins its network.
  network=(--network host -e "PROTEODESK_SITE=$CONSOLE_URL" -e "PROTEODESK_API=127.0.0.1:${API_URL##*:}"
    -v "$TOOLS/host-network.Caddyfile:/etc/caddy/host-network.Caddyfile:ro")
  config=/etc/caddy/host-network.Caddyfile
  interfaces_on_host=1
else
  network=(-p "127.0.0.1:${CONSOLE_URL##*:}:8443" -e PROTEODESK_SITE=https://localhost:8443
    -e "PROTEODESK_API=host.docker.internal:${API_URL##*:}")
  config=/etc/caddy/Caddyfile
fi
caddy="$(docker run -d --rm "${network[@]}" -v "$PWD/Caddyfile:/etc/caddy/Caddyfile:ro" -v "$PWD/out:/srv:ro" \
  caddy:2-alpine@sha256:003a97808e781aa9f7e75cc2f43d34d461099031faf5e20faefb9f61126836f0 caddy run --config "$config")"
trap 'docker rm -f "$caddy" ${directory:+"$directory"} >/dev/null' EXIT
directory="$(docker create --rm --tmpfs /var/lib/ldap -v "$TOOLS/../api/tests/ldap:/config:ro" \
  -p 127.0.0.1::636 --entrypoint /usr/sbin/slapd osixia/openldap:1.5.0@sha256:18742e9c449c9c1afe129d3f2f3ee15fb34cc43e5f940a20f3399728f41d7c28 -f /config/slapd-tls.conf -h "ldap:/// ldaps:///" -d 0)"
docker cp -q "$MAILBOX/." "$directory:/certificate" # Docker may not see the temporary folder, so it is not mounted.
docker start "$directory" >/dev/null
for _ in $(seq 1 60); do docker exec "$directory" ldapwhoami -x >/dev/null 2>&1 && break; sleep 0.5; done
docker exec -i "$directory" ldapadd -x -D cn=admin,dc=example,dc=test -w synthetic <tests/directory.ldif >/dev/null
DIRECTORY_URL="ldaps://localhost:$(docker port "$directory" 636/tcp | head -1 | sed 's/.*://')"
export DIRECTORY_URL
for _ in $(seq 1 60); do curl -fsk "$CONSOLE_URL/admin/v1/health" >/dev/null && break; sleep 0.25; done
if [ -n "${interfaces_on_host:-}" ]; then
  # Docker Engine adds a network interface to the host for each container. The interface gets its IPv6 address up to some
  # seconds after the container runs, and then Chromium stops open requests with ERR_NETWORK_CHANGED. So wait for silence.
  for round in $(seq 1 10); do
    changes="$({ timeout 3 ip -o monitor link address || [ $? = 124 ]; })"
    [ -n "$changes" ] || break
    printf 'Network interfaces still change:\n%s\n' "$changes"
    [ "$round" -lt 10 ] || { echo "The network interfaces of the host do not settle." >&2; exit 1; }
  done
fi
npm run test -- "$@"
