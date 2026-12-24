#!/usr/bin/env bash
# Run a command against the real management service with a disposable PostgreSQL.
# The command gets API_URL, SETUP_CODE, POSTGRES_CONTAINER and PROTEODESK_SERVICE_SECRET.
# Usage: with-service.sh <command> [arguments]
set -euo pipefail
API="$(cd "$(dirname "$0")/../api" && pwd)"
cargo build --locked --manifest-path "$API/Cargo.toml"
service="${CARGO_TARGET_DIR:-$API/target}/debug/proteodesk-management"
POSTGRES_CONTAINER="$(docker run -d --rm --tmpfs /var/lib/postgresql/data -e POSTGRES_PASSWORD=synthetic -p 127.0.0.1::5432 postgres:17-alpine -c fsync=off)"
server=""
trap '[ -z "$server" ] || kill "$server"; docker rm -f "$POSTGRES_CONTAINER" >/dev/null; rm -f "$PROTEODESK_SECRETS_KEY_FILE"' EXIT
PROTEODESK_SECRETS_KEY_FILE="$(mktemp)"
export PROTEODESK_SECRETS_KEY_FILE
"$service" secrets-key >"$PROTEODESK_SECRETS_KEY_FILE"
for _ in $(seq 1 60); do docker exec "$POSTGRES_CONTAINER" pg_isready -qh 127.0.0.1 -U postgres && break; sleep 0.5; done
port="$(docker port "$POSTGRES_CONTAINER" 5432/tcp | head -1 | sed 's/.*://')"
export DATABASE_URL="postgres://postgres:synthetic@127.0.0.1:$port/postgres"
API_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
export PROTEODESK_LISTEN="127.0.0.1:$API_PORT" API_URL="http://127.0.0.1:$API_PORT" POSTGRES_CONTAINER
# Without a public address the service takes no proofs from devices.
export PROTEODESK_PUBLIC_ADDRESS="${PROTEODESK_PUBLIC_ADDRESS:-https://desk.example.test}"
export PROTEODESK_SERVICE_SECRET="synthetic service secret, only for tests"
SETUP_CODE="$("$service" setup-code)"
export SETUP_CODE
"$service" serve &
server=$!
for _ in $(seq 1 60); do curl -fs "$API_URL/admin/v1/health" >/dev/null && break; sleep 0.25; done
"$@"
