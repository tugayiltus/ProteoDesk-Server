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
  exec "$TOOLS/with-service.sh" "$TOOLS/check-web.sh" --browsers "$@"
fi
shift
caddy="$(docker run -d --rm -p 127.0.0.1::8443 -e PROTEODESK_SITE=https://localhost:8443 \
  -e "PROTEODESK_API=host.docker.internal:${API_URL##*:}" -v "$PWD/Caddyfile:/etc/caddy/Caddyfile:ro" \
  -v "$PWD/out:/srv:ro" caddy:2-alpine)"
trap 'docker rm -f "$caddy" >/dev/null' EXIT
CONSOLE_URL="https://localhost:$(docker port "$caddy" 8443/tcp | head -1 | sed 's/.*://')"
export CONSOLE_URL
for _ in $(seq 1 60); do curl -fsk "$CONSOLE_URL/admin/v1/health" >/dev/null && break; sleep 0.25; done
npm run test -- "$@"
