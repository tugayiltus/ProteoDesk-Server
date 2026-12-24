#!/usr/bin/env bash
# Format, lint, type check, build and audit the console, then test it in real browsers through Caddy.
# Usage: check-web.sh [playwright arguments]
set -euo pipefail
TOOLS="$(cd "$(dirname "$0")" && pwd)"
cd "$TOOLS/../web"
export PLAYWRIGHT_BROWSERS_PATH=0 # Inside node_modules, away from the browsers of other projects.
if [ "${1:-}" != --browsers ]; then
  [ -d node_modules ] || npm ci
  npx playwright install --only-shell chromium webkit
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
caddy="$(docker run -d --rm -p "127.0.0.1:${CONSOLE_URL##*:}:8443" -e PROTEODESK_SITE=https://localhost:8443 \
  -e "PROTEODESK_API=host.docker.internal:${API_URL##*:}" -v "$PWD/Caddyfile:/etc/caddy/Caddyfile:ro" \
  -v "$PWD/out:/srv:ro" caddy:2-alpine)"
trap 'docker rm -f "$caddy" >/dev/null' EXIT
for _ in $(seq 1 60); do curl -fsk "$CONSOLE_URL/admin/v1/health" >/dev/null && break; sleep 0.25; done
npm run test -- "$@"
