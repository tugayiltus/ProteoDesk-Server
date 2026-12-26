#!/usr/bin/env bash
# Like management.sh with a command, but with the management service, hbbs and hbbr of the older version.
# Its commit is OLD_COMMIT in ../standalone/run.sh. It replaces the programs of build-hbbs.sh in target/hbbs.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$LAB/../../.." && pwd)"
SOURCE="$LAB/target/previous-server"
commit="$(sed -n 's/^OLD_COMMIT=\([0-9a-f]\{40\}\).*/\1/p' "$LAB/../standalone/run.sh")"
[ -n "$commit" ] || { echo "no OLD_COMMIT in ../standalone/run.sh" >&2; exit 1; }
if [ ! -e "$SOURCE" ]; then
  git -C "$ROOT" fetch -q --depth 1 https://github.com/tugayiltus/ProteoDesk-Server "$commit"
  git -C "$ROOT" worktree add --quiet --detach "$SOURCE" "$commit"
  git -C "$SOURCE" submodule update --init --quiet
fi
# Both versions are built in the same folder of this volume, and cargo would take the newer programs for the older source.
docker volume rm --force proteodesk-lab-target
"$SOURCE/management/tests/lab/build-hbbs.sh"
docker volume rm --force proteodesk-lab-target
if cmp -s "$SOURCE/management/tests/lab/target/hbbs/hbbs" "$LAB/target/hbbs/hbbs"; then
  echo "the older hbbs is the same program as the new one" >&2
  exit 1
fi
mkdir -p "$LAB/target/hbbs"
cp "$SOURCE/management/tests/lab/target/hbbs/"{hbbs,hbbr} "$LAB/target/hbbs"
echo "the servers are from $commit"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/management/api/target}"
export PROTEODESK_TRUSTED_PROXY=127.0.0.1 PROTEODESK_PUBLIC_ADDRESS=https://api:21115
"$SOURCE/management/tools/with-service.sh" "$LAB/management.sh" "$@"
