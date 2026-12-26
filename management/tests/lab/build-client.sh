#!/usr/bin/env bash
# Build the Rust part of the ProteoDesk client for the laboratory: target/client/rustdesk. The source is mounted read-only.
# Stops the build when the computer has less than 10 GB of free disk space.
# CLIENT_SOURCE names a source folder to build instead of the pinned commit.
set -euo pipefail
# The only place that names the client under test.
CLIENT_REPOSITORY=https://github.com/tugayiltus/ProteoDesk
CLIENT_COMMIT=81dbc5885dc98c1332def586e23c8be3ee4680b2
LAB="$(cd "$(dirname "$0")" && pwd)"
OUT="$LAB/target/client"
IMAGE=proteodesk-lab-client-build
MIN_FREE_GB=10
free_gb() { df -Pk "$LAB" | awk 'END { print int($4 / 1048576) }'; }
enough_space() { [ "$(free_gb)" -ge "$MIN_FREE_GB" ] || { echo "Less than $MIN_FREE_GB GB of disk space is free" >&2; return 1; }; }
mkdir -p "$OUT"
enough_space
if [ -z "${CLIENT_SOURCE:-}" ]; then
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
  -v proteodesk-lab-client-target:/target \
  -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=3 -e CARGO_PROFILE_RELEASE_LTO=off \
  -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 -e CARGO_PROFILE_RELEASE_OPT_LEVEL=1 \
  "$IMAGE" sh -euc '
    until [ -e /start ]; do sleep 0.2; done
    mkdir /build && cd /source && tar -c --exclude=./.git --exclude=./target . | tar -x -C /build
    # build.rs writes src/version.rs, and the kept target folder would skip it.
    touch /build/build.rs
    cd /build && cargo build --locked --release --features linux-pkg-config --bin rustdesk
    cp /target/release/rustdesk /out/rustdesk')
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
echo "built, $(free_gb) GB of disk space is free"
