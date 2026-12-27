#!/usr/bin/env bash
# Makes a bundle that installs or updates a server without the internet, for the processor of this computer: the images
# of build-images.sh, the image of the database, the Compose files and the programs. Nothing is uploaded.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

[ $# = 1 ] || {
    echo 'usage: make-bundle.sh FOLDER, which is not there yet' >&2
    exit 2
}
target=$(realpath -m "$1")
images=$here/target/images.env
[ ! -e "$target" ] || fail "$target is already there"
[ -r "$images" ] || fail "cannot read $images. Run build-images.sh first"

# "docker load" does not always bring back the digest from the registry, and then Compose would ask the registry for the
# image. So the bundle has the image under a name of its own. Here it is fetched by its digest.
pinned=$(sed -n 's/^ *image: \(postgres:.*@sha256:[0-9a-f]*\)$/\1/p' "$here/compose.yaml")
[ -n "$pinned" ] || fail 'compose.yaml names no image of the database with a digest'
version=${pinned#*:} digest=${pinned##*:}
database=proteodesk-database:${version%%@*}-${digest:0:12}
docker image inspect "$pinned" >/dev/null 2>&1 || docker pull --quiet "$pinned"
docker tag "$pinned" "$database"

partial=$target.partial
trap 'rm -rf "${partial:?}"' EXIT
mkdir -p "$partial/images"
cp "$here"/{offline,setup,preflight,backup,restore,recovery,oss-inventory,oss-migrate,oss-source}.sh "$partial/"
cp "$here"/{README,BACKUP,MIGRATION,LIMITS}.md "$here/start.yaml" "$images" "$partial/"
sed "s|image: $pinned\$|image: $database|" "$here/compose.yaml" >"$partial/compose.yaml"
architecture=$(docker version --format '{{.Server.Arch}}')
echo "$architecture" >"$partial/$ARCHITECTURE"
for part in hbbs hbbr management console database; do
    name=$database
    [ "$part" = database ] || name=$(setting "PROTEODESK_${part^^}_IMAGE" "$images")
    [ "$(docker image inspect --format '{{.Architecture}}' "$name")" = "$architecture" ] || fail "the image $name is not for $architecture"
    docker save --output "$partial/images/$part.tar" "$name"
done
(cd "$partial" && find . -type f ! -path "./$SUMS" -print0 | sort -z | xargs -0 sha256sum >"$SUMS")
"$partial/offline.sh" check
mv "$partial" "$target"
echo "The bundle is ready: $target"
