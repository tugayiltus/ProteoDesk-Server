#!/usr/bin/env bash
# Tells what a RustDesk server has and what a move to ProteoDesk does not take along. It changes nothing: it copies the
# files to a private folder, looks at the copy and removes it. The server may run meanwhile.
# Exit code 0: it can move. 1: something stands against it. 2: wrong use.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"
# shellcheck source=oss-source.sh
. "$here/oss-source.sh"

usage() {
    cat >&2 <<END
usage: oss-inventory.sh --source FOLDER [--hbbs CONTAINER] [--hbbr CONTAINER]

$SOURCE_USAGE
END
    exit 2
}
while [ $# -gt 0 ]; do
    if [ $# -lt 2 ] || ! source_option "$1" "$2"; then usage; fi
    shift 2
done
[ -n "$source" ] || usage
need_root
umask 077
source=$(realpath -m "$source")
open_source

copy=$(mktemp -d)
trap 'rm -rf "${copy:?}"' EXIT
copy_source "$source" "$copy" || fail "$source has no files of a server, or they change all the time"
survey "$copy"

echo 'RustDesk server'
echo "  folder: $source"
echo "  version: $version"
echo "  public key: ${server_public_key:-none}"
echo "  running: $(running_on "$source" | paste -sd ' ' - | grep . || echo no)"
echo "  devices: $device_count"
echo
echo 'Start options that clients notice'
effective_options | sed 's/^/  /'

echo
echo 'Not taken over'
if [ "$device_count" -gt 0 ]; then
    echo "  trust: $device_count devices come unverified. Each one must be enrolled and prove its key"
    unusable=$(count_of "$copy" "length(CAST(id AS blob)) NOT BETWEEN 1 AND 64 OR id GLOB '*[^!-~]*' OR length(uuid) NOT BETWEEN 1 AND 192")
    echo "  devices with an ID or machine code that the management service cannot use: $unusable. The new hbbs still knows them"
    # These stay in the database of hbbs, which moves as it is.
    for column in user status note info; do
        rows=$(count_of "$copy" "$column IS NOT NULL AND CAST($column AS text) NOT IN ('', '{}')")
        [ "$rows" = 0 ] || echo "  column $column of $rows devices: only hbbs keeps it, the management service does not get it"
    done
fi
echo '  accounts, groups and address books: this server has none. Those in the clients stay there'
for name in rendezvous-servers software-url serial mask; do
    [ -z "${options[hbbs:$name]:-}" ] || echo "  option --$name: hbbs calls it deprecated"
done
for name in "${unknown_names[@]}"; do echo "  setting $name: no RustDesk server knows it"; done
while IFS= read -r name; do
    [[ " ${SOURCE_FILES[*]} $DATABASE_FILE-shm " == *" $name "* ]] || printf '  other file: %q\n' "$name"
done < <(find "$source" -mindepth 1 -maxdepth 1 -printf '%f\n' | sort)

echo
echo 'To note'
echo '  The server does not know the address that its clients use. The new server must answer at the same one.'
[ "$version" = "$TESTED_VERSION" ] || echo "  The move is tested with version $TESTED_VERSION only."
for program in hbbs hbbr; do
    [ -n "${options_from[$program]:-}" ] || echo "  The start options of $program are not known. Name its container with --$program, or the options with --$program-options."
done
if [ ${#problems[@]} -gt 0 ]; then
    echo
    echo 'This server cannot move'
    printf '  %s\n' "${problems[@]}"
    exit 1
fi
