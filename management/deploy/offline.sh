#!/usr/bin/env bash
# Installs or updates a ProteoDesk server from the bundle in this folder, without the internet. See README.md.
# recovery.sh checks every file of the bundle first.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

usage() {
    cat >&2 <<END
usage: offline.sh check
       offline.sh install OPTIONS   the options of setup.sh
       offline.sh update --backup-to FOLDER --sealing-key-to FOLDER [--installation FOLDER]

  check    only checks the bundle
  install  loads the images and prepares a new server with setup.sh
  update   makes a backup with backup.sh, then gives the server the version of this bundle. Settings, keys and data stay

  --installation  folder of the server, $DEFAULT_INSTALLATION if not given
END
    exit 2
}

PARTS_WITH_IMAGE=(hbbs hbbr management console database)
image_of() { # part
    if [ "$1" = database ]; then
        sed -n 's/^ *image: \(proteodesk-database:.*\)$/\1/p' "$here/compose.yaml"
    else
        setting "PROTEODESK_${1^^}_IMAGE" "$here/images.env"
    fi
}
# The IDs that the image in an archive can have: the digest of its configuration, or in the containerd image store of
# Docker the digest of its manifest.
ids_in() { # archive
    tar --extract --to-stdout --file "$1" manifest.json | grep -oE '"Config":"(blobs/sha256/)?[0-9a-f]{64}' | grep -oE '[0-9a-f]{64}$' &&
        tar --extract --to-stdout --file "$1" index.json | grep -oE '"digest":"sha256:[0-9a-f]{64}' | grep -oE '[0-9a-f]{64}$'
}

check() {
    local part architecture
    [ -f "$here/$SUMS" ] || fail 'this is not a bundle. Make one with make-bundle.sh'
    architecture=$(docker version --format '{{.Server.Arch}}')
    [ "$architecture" = "$(cat "$here/$ARCHITECTURE")" ] || fail "the bundle is for $(cat "$here/$ARCHITECTURE"), but this computer is $architecture. Nothing was changed"
    for part in "${PARTS_WITH_IMAGE[@]}"; do
        ids_in "$here/images/$part.tar" >/dev/null || fail "images/$part.tar is not an image of Docker 25 or later. Nothing was changed"
    done
    echo "The bundle is complete: version $(setting PROTEODESK_VERSION "$here/images.env") for $architecture."
    echo 'Its checksums find damage. They do not prove who made it, because bundles have no signature yet. Take it only from a source that you trust.'
}

load() {
    local part name id
    for part in "${PARTS_WITH_IMAGE[@]}"; do
        docker load --quiet --input "$here/images/$part.tar"
        name=$(image_of "$part")
        id=$(docker image inspect --format '{{.Id}}' "$name") || fail "the image $name is not on this computer after loading. The server was not changed"
        grep -qxF "${id#sha256:}" <<<"$(ids_in "$here/images/$part.tar")" || fail "the image $name on this computer is not the one of the bundle. The server was not changed"
    done
}

installation=$DEFAULT_INSTALLATION backup='' key=''
update() {
    local backup_to='' key_to='' name installed new made
    while [ $# -gt 0 ]; do
        [ $# -ge 2 ] || usage
        case $1 in
        --backup-to) backup_to=$2 ;;
        --sealing-key-to) key_to=$2 ;;
        --installation) installation=$2 ;;
        *) usage ;;
        esac
        shift 2
    done
    [ -n "$backup_to" ] && [ -n "$key_to" ] || usage
    installation=$(realpath -m "$installation")
    for name in "$backup_to" "$key_to"; do
        # A bundle with additional files is refused, also by restore.sh later.
        case $(realpath -m "$name")/ in "$(realpath "$here")"/*) fail "$name is in the folder of the bundle. Name another folder. Nothing was changed" ;; esac
    done
    [ -f "$installation/.env" ] && [ -f "$installation/images.env" ] || fail "there is no server in $installation. Nothing was changed"
    installed=$(setting PROTEODESK_VERSION "$installation/images.env")
    new=$(setting PROTEODESK_VERSION "$here/images.env")
    [ "$(printf '%s\n' "$installed" "$new" | sort -V | tail -1)" = "$new" ] ||
        fail "the server has version $installed, and the bundle has the older version $new. Nothing was changed"
    "$here/preflight.sh" --installation "$installation" >&2 || fail 'the computer is not ready for the update. Nothing was changed'
    load

    made=$("$here/backup.sh" --installation "$installation" --to "$backup_to" --sealing-key-to "$key_to")
    echo "$made"
    backup=$(sed -n 's/^Backup: //p' <<<"$made") key=$(sed -n 's/^Key for secrets: //p' <<<"$made")
    # From here on it says how to go back, also after an error.
    trap way_back EXIT
    for name in compose.yaml start.yaml images.env; do
        install -m 644 "$here/$name" "$installation/$name.new"
        mv "$installation/$name.new" "$installation/$name"
    done
    (cd "$installation" && docker compose up --detach --wait --wait-timeout "$HEALTHY_WITHIN_SECONDS") || fail 'the server does not work after the update'
    echo "The server was updated from version $installed to $new."
}
way_back() {
    echo 'To go back to the version and the data from before the update:'
    printf '  sudo %q --backup %q --sealing-key %q --installation %q --replace\n' "$here/restore.sh" "$backup" "$key" "$installation"
}

command=${1:-}
[ $# = 0 ] || shift
case $command in
check)
    [ $# = 0 ] || usage
    check
    ;;
install)
    need_root
    check
    load
    "$here/setup.sh" --images "$here/images.env" "$@"
    ;;
update)
    need_root
    check
    update "$@"
    ;;
*) usage ;;
esac
