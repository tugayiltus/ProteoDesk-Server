#!/usr/bin/env bash
# Build hbbs and hbbr of this repository as static Linux programs for the laboratory: target/hbbs/. The source is mounted read-only.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
SOURCE="$(cd "$LAB/../../.." && pwd)"
IMAGE=rust@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32
mkdir -p "$LAB/target/hbbs"
docker run --rm --cpus 3 --memory 3g \
  -v "$SOURCE:/source:ro" -v "$LAB/target/hbbs:/out" \
  -v proteodesk-lab-cargo:/usr/local/cargo/registry -v proteodesk-lab-cargo-git:/usr/local/cargo/git -v proteodesk-lab-target:/target \
  -e OPENSSL_STATIC=1 -e CARGO_TARGET_DIR=/target -e CARGO_PROFILE_RELEASE_LTO=off -e CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 -e CARGO_PROFILE_RELEASE_OPT_LEVEL=1 \
  -e OWNER="$(id -u):$(id -g)" \
  "$IMAGE" sh -euc '
    apk add --quiet --no-progress musl-dev make pkgconf git openssl-dev openssl-libs-static
    # gen_version writes into the source folder.
    mkdir /build && cd /source && tar -c --exclude=./management --exclude=./.git --exclude=./target . | tar -x -C /build
    cd /build && cargo build --locked --release -p hbbs --bin hbbs --bin hbbr
    cp /target/release/hbbs /target/release/hbbr /out/
    # previous-server.sh writes over them later, without the rights of root.
    chown "$OWNER" /out/hbbs /out/hbbr'
file "$LAB/target/hbbs/hbbs" "$LAB/target/hbbs/hbbr"
