#!/usr/bin/env bash
# Builds the images of ProteoDesk from this source, for the processor of this computer. Nothing is uploaded.
# Writes their names to target/images.env, where setup.sh finds them.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
management=$(dirname "$here")
source=$(dirname "$management")

[ -f "$source/libs/hbb_common/Cargo.toml" ] || {
    echo 'error: libs/hbb_common is empty. Run: git submodule update --init --recursive' >&2
    exit 1
}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$management/api/Cargo.toml" | head -1)
# The commit is in the name, so an installation never changes its programs because somebody built another source.
tag=$version-$(git -C "$source" describe --always --dirty --abbrev=12 --exclude '*')

build() { # part, Dockerfile, context, arguments...
    local part=$1 file=$2 context=$3
    shift 3
    docker build --file "$here/images/$file" --tag "proteodesk-$part:$tag" "$@" "$context"
}
build hbbs servers.Dockerfile "$source" --target hbbs
build hbbr servers.Dockerfile "$source" --target hbbr
build management management.Dockerfile "$management/api"
build console console.Dockerfile "$management"

mkdir -p "$here/target"
cat >"$here/target/images.env" <<END
PROTEODESK_VERSION=$version
PROTEODESK_HBBS_IMAGE=proteodesk-hbbs:$tag
PROTEODESK_HBBR_IMAGE=proteodesk-hbbr:$tag
PROTEODESK_MANAGEMENT_IMAGE=proteodesk-management:$tag
PROTEODESK_CONSOLE_IMAGE=proteodesk-console:$tag
END
echo "The images are ready. Their names are in $here/target/images.env"
