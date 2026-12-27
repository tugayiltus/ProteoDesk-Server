#!/usr/bin/env bash
# Format, lint and test the management API against a disposable PostgreSQL and OpenLDAP.
# Usage: check.sh [cargo test arguments]
set -euo pipefail
cd "$(dirname "$0")/../api"
POSTGRES_IMAGE=postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325
LDAP_IMAGE=osixia/openldap:1.5.0@sha256:18742e9c449c9c1afe129d3f2f3ee15fb34cc43e5f940a20f3399728f41d7c28
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
container="$(docker run -d --rm --tmpfs /var/lib/postgresql/data -e POSTGRES_PASSWORD=synthetic -p 127.0.0.1::5432 "$POSTGRES_IMAGE" -c fsync=off -c max_connections=200)"
trap 'docker rm -f "$container" ${directory:+"$directory"} >/dev/null' EXIT
directory="$(docker run -d --rm --tmpfs /var/lib/ldap -v "$PWD/tests/ldap:/config:ro" -p 127.0.0.1::389 \
  --entrypoint /usr/sbin/slapd "$LDAP_IMAGE" -f /config/slapd.conf -h ldap:/// -d 0)"
for _ in $(seq 1 60); do docker exec "$container" pg_isready -qh 127.0.0.1 -U postgres && break; sleep 0.5; done
port="$(docker port "$container" 5432/tcp | head -1 | sed 's/.*://')"
export DATABASE_URL="postgres://postgres:synthetic@127.0.0.1:$port/postgres"
for _ in $(seq 1 60); do docker exec "$directory" ldapwhoami -x >/dev/null 2>&1 && break; sleep 0.5; done
LDAP_URL="ldap://$(docker port "$directory" 389/tcp | head -1)"
export LDAP_URL
cargo test --locked "$@"
