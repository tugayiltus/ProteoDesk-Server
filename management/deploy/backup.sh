#!/usr/bin/env bash
# Backs up a ProteoDesk server: the database, the key pair of hbbs and hbbr, the configuration and the key that seals
# secrets. The management service and hbbs stop while the data is copied, so that it belongs together.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

usage() {
    cat >&2 <<'END'
usage: backup.sh --installation FOLDER --to FOLDER [--sealing-key-to FOLDER]

  --installation    folder with compose.yaml, images.env, keys and data
  --to              folder that gets the new backup
  --sealing-key-to  another folder, that gets the key for secrets. Needed when the installation has one.
                    Whoever has this key and the backup can read the secrets, so keep them in different places.
END
    exit 2
}

installation='' target='' key_target=''
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || usage
    case $1 in
    --installation) installation=$2 ;;
    --to) target=$2 ;;
    --sealing-key-to) key_target=$2 ;;
    *) usage ;;
    esac
    shift 2
done
[ -n "$installation" ] && [ -n "$target" ] || usage
need_root
umask 077

[ -f "$installation/compose.yaml" ] || fail "$installation has no compose.yaml"
installation=$(realpath "$installation")
target=$(realpath -m "$target")
parts=()
for name in "${PARTS[@]}"; do
    # A link would be saved without what it points to.
    [ ! -L "$installation/$name" ] || fail "$name is a link. The backup needs the file or folder itself"
    [ ! -e "$installation/$name" ] || parts+=("$name")
done
pair=''
for folder in data keys; do
    if [ -f "$installation/$folder/$SERVER_KEY" ] && [ -f "$installation/$folder/$SERVER_KEY.pub" ]; then pair=$folder; fi
done
[ -n "$pair" ] || fail "the key pair of the server ($SERVER_KEY and $SERVER_KEY.pub) is neither in data nor in keys"

keys='' owner=''
key_file=$installation/$SEALING_KEY
if [ -e "$key_file" ]; then
    [ ! -L "$key_file" ] || fail "$SEALING_KEY is a link. The backup needs the file itself"
    keys=$(key_ids "$key_file") && [ -n "$keys" ] || fail "$SEALING_KEY is not a key file"
    owner=$(stat -c %u:%g "$key_file")
    [ -n "$key_target" ] || fail "this installation has a key for secrets. Name a folder for it with --sealing-key-to, apart from the backup"
    key_target=$(realpath -m "$key_target")
    case $key_target/ in "$target"/*) fail 'the key for secrets must not be in the folder of the backup' ;; esac
    case $target/ in "$key_target"/*) fail 'the backup must not be in the folder of the key for secrets' ;; esac
fi
in_use=$(in_database "$KEYS_IN_USE" </dev/null) || fail 'cannot read the database. Is the service "database" running?'
for id in $in_use; do
    grep -qxF "$id" <<<"$keys" || fail "the database has secrets of the key $id, but $SEALING_KEY does not have this key"
done

name=proteodesk-$(date -u +%Y%m%dT%H%M%SZ)
partial=$target/$name.partial
test_copy=proteodesk_backup_test
stopped=()
testing=''
start_again() {
    if [ ${#stopped[@]} -gt 0 ] && ! compose start "${stopped[@]}" >&2; then
        echo "error: cannot start again: ${stopped[*]}" >&2
        return 1
    fi
    stopped=()
}
finish() {
    code=$?
    trap - EXIT
    start_again || code=1
    [ -z "$testing" ] || in_database "$DROP" "$test_copy" </dev/null >&2 || true
    if [ "$code" != 0 ]; then
        rm -rf "${partial:?}"
        [ -z "$keys" ] || rm -f "${key_target:?}/${name:?}.key.partial"
        echo 'error: no backup was made' >&2
    fi
    exit "$code"
}
[ ! -e "$target/$name" ] || fail "$target/$name is already there"
trap finish EXIT
trap 'exit 130' INT TERM HUP
mkdir -p "$target" ${keys:+"$key_target"}
mkdir "$partial"

running=$(compose ps --services --status running)
mapfile -t stopped < <(grep -xE "$WRITERS" <<<"$running")
[ ${#stopped[@]} = 0 ] || compose stop "${stopped[@]}" >&2
migration=$(in_database "$MIGRATION_OF" </dev/null)
in_database "$ROW_COUNTS" </dev/null >"$partial/row-counts"
in_database "$DUMP" </dev/null >"$partial/database.dump"
tar --create --numeric-owner --anchored --exclude="$SEALING_KEY" --file "$partial/files.tar" -C "$installation" "${parts[@]}"
[ -z "$keys" ] || install -m 600 "$key_file" "$key_target/$name.key.partial"
start_again

# The key can also be in another file, such as a copy that somebody made.
if [ -n "$keys" ] && grep -qaiF -f "$key_file" "$partial/files.tar"; then
    fail "a file of the installation next to $SEALING_KEY also holds the key for secrets. Remove it there first"
fi
testing=yes
in_database "$LOAD" "$test_copy" <"$partial/database.dump" >&2
in_database "$ROW_COUNTS" "$test_copy" </dev/null | cmp - "$partial/row-counts" >&2 || fail 'the copy of the database is not complete'

cat >"$partial/manifest" <<END
format=$FORMAT
created=$(date -u +%Y-%m-%dT%H:%M:%SZ)
migration=$migration
sealing_keys=$(paste -sd ' ' - <<<"$keys")
sealing_key_owner=$owner
END
(cd "$partial" && sha256sum "${BACKUP_FILES[@]}" >"$SUMS")
sync
# The key comes first, so a finished backup always has one.
[ -z "$keys" ] || mv "$key_target/$name.key.partial" "$key_target/$name.key"
mv "$partial" "$target/$name"

echo "Backup: $target/$name"
[ -z "$keys" ] || echo "Key for secrets: $key_target/$name.key"
for file in "$installation"/* "$installation"/.[!.]*; do
    [ -e "$file" ] || continue
    printf '%s\n' "${PARTS[@]}" | grep -qxF "$(basename "$file")" || echo "Not in the backup: $file"
done
echo 'The backup holds the private key of the server and the password of the database. Nobody else may read it.'
