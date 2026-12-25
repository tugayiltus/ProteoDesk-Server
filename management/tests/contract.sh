#!/usr/bin/env bash
# Run the client API contract tests against the real management service and a disposable PostgreSQL.
# Usage: contract.sh [pytest arguments]
set -euo pipefail
TESTS="$(cd "$(dirname "$0")" && pwd)"
if [ -z "${API_URL:-}" ]; then
  exec "$TESTS/../tools/with-service.sh" "$TESTS/contract.sh" "$@"
fi
python3 "$TESTS/seed.py" "$API_URL" "$SETUP_CODE" | docker exec -i "$POSTGRES_CONTAINER" psql -qv ON_ERROR_STOP=1 -U postgres
COMPAT_BASE_URL="$API_URL" "$TESTS/compat/run.sh" "$@"
