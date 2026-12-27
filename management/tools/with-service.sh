#!/usr/bin/env bash
# Run a command against the real management service with a disposable PostgreSQL.
# The command gets API_URL, SETUP_CODE, POSTGRES_CONTAINER, PROTEODESK_SERVICE_SECRET and MAILBOX: a temporary
# folder with the ports of a test mail server and a test sign-in provider, and the last message to each address.
# Usage: with-service.sh <command> [arguments]
set -euo pipefail
TOOLS="$(cd "$(dirname "$0")" && pwd)"
API="$TOOLS/../api"
cargo build --locked --manifest-path "$API/Cargo.toml"
service="${CARGO_TARGET_DIR:-$API/target}/debug/proteodesk-management"
POSTGRES_CONTAINER="$(docker run -d --rm --tmpfs /var/lib/postgresql/data -e POSTGRES_PASSWORD=synthetic -p 127.0.0.1::5432 postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325 -c fsync=off)"
server="" mail_server="" provider="" MAILBOX=""
trap '[ -z "$server" ] || kill "$server"; [ -z "$mail_server" ] || kill "$mail_server"; [ -z "$provider" ] || kill "$provider"; docker rm -f "$POSTGRES_CONTAINER" >/dev/null; rm -f "$PROTEODESK_SECRETS_KEY_FILE"; [ -z "$MAILBOX" ] || rm -rf "$MAILBOX"' EXIT
MAILBOX="$(mktemp -d)"
export MAILBOX PROTEODESK_MAIL_CA_FILE="$MAILBOX/certificate.pem" PROTEODESK_PROVIDER_CA_FILE="$MAILBOX/certificate.pem"
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -config "$TOOLS/mailbox.cnf" \
  -keyout "$MAILBOX/key.pem" -out "$MAILBOX/certificate.pem" 2>/dev/null
python3 "$TOOLS/mailbox.py" "$MAILBOX" &
mail_server=$!
python3 "$TOOLS/provider.py" "$MAILBOX" &
provider=$!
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
for _ in $(seq 1 60); do [ -s "$MAILBOX/port" ] && [ -s "$MAILBOX/provider-port" ] && break; sleep 0.25; done
"$service" serve &
server=$!
for _ in $(seq 1 60); do curl -fs "$API_URL/admin/v1/health" >/dev/null && break; sleep 0.25; done
"$@"
