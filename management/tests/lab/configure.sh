#!/usr/bin/env bash
# Point both clients at the lab server and print their IDs.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
DEBIAN=debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
SYNTHETIC_PASSWORD=lab-Synthetic-1
in_client() { local s="$1"; shift; docker compose -f "$LAB/compose.yaml" exec -T "$s" "$@" 2>/dev/null; }

# Right after the start, neither the clients nor the key of the server are there.
ready() { [ -n "$(in_client target lab-client --get-id)" ] && [ -n "$(in_client controller lab-client --get-id)" ]; }
for _ in $(seq 1 60); do ready && break; sleep 1; done
ready || { echo "the clients did not start" >&2; exit 1; }

key="$(docker run --rm --network none -v proteodesk-lab_server-data:/d:ro "$DEBIAN" cat /d/id_ed25519.pub)"
for s in target controller; do
  in_client "$s" lab-client --option custom-rendezvous-server hbbs
  in_client "$s" lab-client --option key "$key"
done
in_client target lab-client --password "$SYNTHETIC_PASSWORD"
sleep 6
for s in target controller; do
  echo "$s id=$(in_client "$s" lab-client --get-id | tail -1)" \
       "server=$(in_client "$s" lab-client --option custom-rendezvous-server | tail -1)" \
       "machine=$(in_client "$s" cut -c1-6 /etc/machine-id)"
done
