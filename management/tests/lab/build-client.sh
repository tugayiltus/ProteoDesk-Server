#!/usr/bin/env bash
# Build the Rust part of the ProteoDesk client for the laboratory. The source is mounted read-only.
# Usage: build-client.sh [client | client-previous]
# The program is target/<name>/proteodesk, or rustdesk for the previous client, which still had the names of RustDesk.
# Stops the build when the computer has less than 10 GB of free disk space.
# CLIENT_SOURCE names a source folder to build instead of the pinned commit.
set -euo pipefail
# The only place that names the clients under test.
CLIENT_REPOSITORY=https://github.com/tugayiltus/ProteoDesk
CLIENT_COMMIT=5548ac07fdb70c2873d8d6bc4a98d44dbfbf82a1
# There is no release yet. This is the last commit before the client got updates from the management service, as the older
# server in ../standalone/run.sh is the last one before it offered them. It already has strategies, ID changes and orders,
# and it is from before the client got the names of ProteoDesk, so it has the program, settings and logs of RustDesk.
PREVIOUS_COMMIT=a0d6b50a709e71664dfb796b16b5e6dd6874d877
NAME="${1:-client}"
PROGRAM=proteodesk
case "$NAME" in
  client) ;;
  client-previous) CLIENT_COMMIT="$PREVIOUS_COMMIT" PROGRAM=rustdesk ;;
  *) echo "usage: build-client.sh [client | client-previous]" >&2; exit 64 ;;
esac
LAB="$(cd "$(dirname "$0")" && pwd)"
OUT="$LAB/target/$NAME"
IMAGE=proteodesk-lab-client-build
MIN_FREE_GB=10
free_gb() { df -Pk "$LAB" | awk 'END { print int($4 / 1048576) }'; }
enough_space() { [ "$(free_gb)" -ge "$MIN_FREE_GB" ] || { echo "Less than $MIN_FREE_GB GB of disk space is free" >&2; return 1; }; }
mkdir -p "$OUT"
enough_space
if [ -n "${CLIENT_SOURCE:-}" ]; then
  CLIENT_COMMIT="$CLIENT_SOURCE"
else
  CLIENT_SOURCE="$LAB/target/client-source"
  git init -q "$CLIENT_SOURCE"
  git -C "$CLIENT_SOURCE" fetch -q --depth 1 "$CLIENT_REPOSITORY" "$CLIENT_COMMIT"
  git -C "$CLIENT_SOURCE" checkout -q --force --detach "$CLIENT_COMMIT"
  git -C "$CLIENT_SOURCE" submodule update -q --init --recursive --depth 1
fi
SOURCE="$(cd "$CLIENT_SOURCE" && pwd)"
docker build -q -t "$IMAGE" - < "$LAB/client-build.Dockerfile"
container=$(docker run -d --rm --cpus 3 --memory 3500m \
  -v "$SOURCE:/source:ro" -v "$OUT:/out" \
  -v proteodesk-lab-client-cargo:/usr/local/cargo/registry -v proteodesk-lab-client-cargo-git:/usr/local/cargo/git \
  -v "proteodesk-lab-$NAME-target:/target" \
  -e PROGRAM="$PROGRAM" -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=3 -e CARGO_PROFILE_RELEASE_LTO=off \
  -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 -e CARGO_PROFILE_RELEASE_OPT_LEVEL=1 \
  "$IMAGE" sh -euc '
    until [ -e /start ]; do sleep 0.2; done
    mkdir /build && cd /source && tar -c --exclude=./.git --exclude=./target . | tar -x -C /build
    # build.rs writes src/version.rs, and the kept target folder would skip it.
    touch /build/build.rs
    cd /build && cargo build --locked --release --features linux-pkg-config --bin "$PROGRAM"
    cp "/target/release/$PROGRAM" "/out/$PROGRAM"')
trap 'docker rm -f "$container" >/dev/null 2>&1 || true' EXIT
docker logs -f "$container" &
logs=$!
# The exit status is read by a waiting process, because the container removes itself.
docker wait "$container" > "$LAB/target/client-status" &
waiting=$!
docker exec "$container" touch /start
while kill -0 "$waiting" 2>/dev/null; do enough_space; sleep 5; done
wait "$logs" || true
[ "$(cat "$LAB/target/client-status")" = 0 ]
echo "$CLIENT_COMMIT" >"$OUT/commit"
echo "built $CLIENT_COMMIT, $(free_gb) GB of disk space is free"
