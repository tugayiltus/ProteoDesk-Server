#!/usr/bin/env bash
# Writes one list of components (SBOM, CycloneDX) for each image that build-images.sh made, and checks the lists.
# Usage: management/tools/make-sbom.sh EMPTY_FOLDER. Needs Linux, Docker, Rust, Python 3.11 and the internet.
set -euo pipefail
[ $# = 1 ] || { echo "usage: $0 EMPTY_FOLDER" >&2; exit 2; }
mkdir -p "$1"
[ -z "$(ls -A "$1")" ] || { echo "error: $1 is not empty" >&2; exit 1; }
out=$(cd "$1" && pwd)
tools=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
management=$(dirname "$tools")
source=$(dirname "$management")
images=$management/deploy/target/images.env
[ -r "$images" ] || { echo "error: cannot read $images. Run build-images.sh first" >&2; exit 1; }
setting() { sed -n "s/^$1=//p" "$images"; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
case $(uname -m) in
x86_64)
    syft=amd64 syft_sum=8bf6b1b9f1cd0b9eaca595f8f4b45f5d2815850a5b0f78d31fac0023772d24e8
    cli=x64 cli_sum=bfc8b2538da86fe239bc53658bbb63c1c8c510a293c1e6891aa5bea5d3c58746
    ;;
aarch64)
    syft=arm64 syft_sum=3d9c44f7ce58599d3bd81461dfec1db79d0df5590485376831b079896448b1e2
    cli=arm64 cli_sum=b2e9fdf9665ef49868a2ec012171c6e785dcd69745bc5869e53e4f4bfb096a5f
    ;;
*) echo "error: no tools for $(uname -m)" >&2 && exit 1 ;;
esac
curl -fsSL --retry 3 -o "$work/syft.tar.gz" "https://github.com/anchore/syft/releases/download/v1.58.0/syft_1.58.0_linux_$syft.tar.gz"
echo "$syft_sum  $work/syft.tar.gz" | sha256sum -c -
curl -fsSL --retry 3 -o "$work/cyclonedx" "https://github.com/CycloneDX/cyclonedx-cli/releases/download/v0.33.1/cyclonedx-linux-$cli"
echo "$cli_sum  $work/cyclonedx" | sha256sum -c -
tar -xzf "$work/syft.tar.gz" -C "$work" syft
chmod +x "$work/cyclonedx"

inputs=$work/inputs
mkdir "$inputs"
database=$(sed -n 's/^ *image: \(postgres:.*@sha256:[0-9a-f]*\)$/\1/p' "$management/deploy/compose.yaml")
docker image inspect "$database" >/dev/null 2>&1 || docker pull --quiet "$database"
for part in hbbs hbbr management console database; do
    name=$database
    [ "$part" = database ] || name=$(setting "PROTEODESK_${part^^}_IMAGE")
    SYFT_CHECK_FOR_APP_UPDATE=false SYFT_GOLANG_SEARCH_REMOTE_LICENSES=true \
        "$work/syft" scan --quiet --output "cyclonedx-json=$inputs/$part.image.json" "docker:$name"
done

crates() { # part, folder, package, system
    (cd "$2" && cargo tree --locked --package "$3" --target "$(uname -m)-unknown-linux-$4" --edges normal,no-proc-macro \
        --prefix none --no-dedupe --format '{p}|{l}') >"$inputs/$1.cargo"
}
# hbbr is a second program of the package hbbs.
crates hbbs "$source" hbbs musl
crates hbbr "$source" hbbs musl
crates management "$management/api" proteodesk-management gnu

# The programs of the servers contain these libraries, but their images do not show them.
stage() { docker build --quiet --target build --file "$management/deploy/images/$1" "$2"; }
servers=$(stage servers.Dockerfile "$source")
docker run --rm "$servers" sh -c 'rustc --version && apk list --installed openssl-libs-static musl-dev 2>/dev/null' >"$inputs/hbbs.build"
cp "$inputs/hbbs.build" "$inputs/hbbr.build"
docker run --rm "$(stage management.Dockerfile "$management/api")" rustc --version >"$inputs/management.build"

date=$(TZ=UTC git -C "$source" log -1 --format=%cd --date=format-local:%Y-%m-%dT%H:%M:%SZ)
python3 "$tools/sbom.py" make "$inputs" "$out" --version "$(setting PROTEODESK_VERSION)" --date "$date"
python3 "$tools/sbom.py" check "$inputs" "$out"
for file in "$out"/*.cdx.json; do
    "$work/cyclonedx" validate --input-file "$file" --input-version v1_6 --fail-on-errors
done
