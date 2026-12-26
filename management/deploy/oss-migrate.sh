#!/usr/bin/env bash
# Moves a RustDesk server to an installation of ProteoDesk: the key pair and every device ID stay, so that clients
# connect again without a change. The old server only gets read. Every step can be interrupted: the next run goes on.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"
# shellcheck source=oss-source.sh
. "$here/oss-source.sh"

usage() {
    cat >&2 <<END
usage: oss-migrate.sh backup   --source FOLDER --to FOLDER [options of the source]
       oss-migrate.sh rehearse --source FOLDER --installation FOLDER --owner USER-NAME [options of the source]
       oss-migrate.sh migrate  --source FOLDER --installation FOLDER --owner USER-NAME --backup FOLDER
                               [--replace] [--accept-options]
       oss-migrate.sh back     --source FOLDER --installation FOLDER --backup FOLDER [--replace] [--start CONTAINER]...

$SOURCE_USAGE
  --to              folder that gets the new backup
  --backup          the backup from "backup". The old server must not have run since then
  --installation    folder of ProteoDesk with compose.yaml, images.env and data
  --owner           global administrator who gets the devices
  --replace         migrate: put a key pair and database that the installation already has aside
                    back: write the files of the backup over a source that no longer works
  --accept-options  go on although the new server has other start options than the old one
  --start           container of the old server to start after the way back
END
    exit 2
}

command=${1-}
case $command in backup | rehearse | migrate | back) shift ;; *) usage ;; esac
installation='' target='' backup='' owner='' replace='' accept_options='' start=()
while [ $# -gt 0 ]; do
    case $command:$1 in
        migrate:--replace | back:--replace) replace=yes && shift && continue ;;
        migrate:--accept-options) accept_options=yes && shift && continue ;;
    esac
    [ $# -ge 2 ] || usage
    case $command:$1 in
        backup:--to) target=$2 ;;
        rehearse:--installation | migrate:--installation | back:--installation) installation=$2 ;;
        rehearse:--owner | migrate:--owner) owner=$2 ;;
        migrate:--backup | back:--backup) backup=$2 ;;
        back:--start) start+=("$2") ;;
        *:--source) source=$2 ;;
        backup:--* | rehearse:--*) source_option "$1" "$2" || usage ;;
        *) usage ;;
    esac
    shift 2
done
[ -n "$source" ] || usage
case $command in
    backup) [ -n "$target" ] || usage ;;
    rehearse) [ -n "$installation" ] && [ -n "$owner" ] || usage ;;
    migrate) [ -n "$installation" ] && [ -n "$owner" ] && [ -n "$backup" ] || usage ;;
    back) [ -n "$installation" ] && [ -n "$backup" ] || usage ;;
esac
need_root
umask 077
# Once, here. Later a path with a link is a path that somebody changed.
source=$(realpath -m "$source")
[ -z "$target" ] || target=$(realpath -m "$target")
[ -z "$installation" ] || installation=$(realpath -m "$installation")
[ -z "$backup" ] || backup=$(realpath -m "$backup")

OSS_FORMAT=1
START_SECONDS=60
LOCK_SECONDS=60
REHEARSAL_LABEL=org.proteodesk.rehearsal
work=''
rehearsal=''
finish() {
    [ -z "$rehearsal" ] || docker rm --force "$rehearsal" >/dev/null || true
    [ -z "$work" ] || rm -rf "${work:?}"
}
trap finish EXIT

# --- The backup of the old server ---

make_backup() {
    local name partial
    open_source
    refuse_running "$source"
    case $target/ in "$source"/*) fail 'the backup must not be in the folder of the old server' ;; esac
    name=rustdesk-$(date -u +%Y%m%dT%H%M%SZ)
    [ ! -e "$target/$name" ] || fail "$target/$name is already there"
    make_folder "$target"
    # What an interrupted run left has the private key and must not stay.
    rm -rf "$target"/.rustdesk-backup.*
    partial=$(mktemp -d "$target/.rustdesk-backup.XXXXXX")
    work=$partial
    mkdir "$partial/files"
    copy_source "$source" "$partial/files" || fail "$source has no files of a server, or they change all the time"
    refuse_running "$source"
    sums_of "$partial/files" >"$partial/files.sums"
    # The look at the database can write to its copy, so it gets one of its own.
    mkdir "$partial/look"
    cp "$partial/files/"* "$partial/look/"
    survey "$partial/look"
    [ ${#problems[@]} -eq 0 ] || fail "$(printf '%s. ' "${problems[@]}")"
    rm -rf "$partial/look"
    printf 'format=%s\nversion=%s\npublic_key=%s\ndevices=%s\n' "$OSS_FORMAT" "$version" "$server_public_key" "$device_count" >"$partial/manifest"
    effective_options >"$partial/options"
    (cd "$partial" && sha256sum files.sums manifest options >"$SUMS")
    [ "$(sums_of "$partial/files")" = "$(cat "$partial/files.sums")" ] || fail 'the backup changed while it was written'
    mv -T "$partial" "$target/$name"
    work=''
    echo "Backup of $device_count devices: $target/$name"
    echo 'It has the private key of the server. Keep it where only administrators can read it.'
}

entry() { sed -n "s/^$1=//p" "$backup/manifest"; }
check_backup() {
    refuse_open_path "$backup"
    [ -f "$backup/manifest" ] && [ -f "$backup/$SUMS" ] || fail "$backup is not a backup of oss-migrate.sh"
    (cd "$backup" && sha256sum --check --quiet --strict "$SUMS" >&2) || fail "the backup $backup is damaged"
    [ "$(entry format)" = "$OSS_FORMAT" ] || fail 'the backup has a format that this program does not know'
    [ "$(sums_of "$backup/files")" = "$(cat "$backup/files.sums")" ] || fail "the backup $backup is damaged"
    server_public_key=$(entry public_key)
    device_count=$(entry devices)
}

# --- The installation of ProteoDesk ---

open_installation() {
    [ -f "$installation/compose.yaml" ] || fail "$installation has no compose.yaml"
    [ -d "$installation/data" ] || fail "$installation has no folder data"
    data=$(realpath "$installation/data")
    case $data/ in "$source"/*) fail 'the old server and the installation must not share a folder' ;; esac
    case $source/ in "$data"/*) fail 'the old server and the installation must not share a folder' ;; esac
    refuse_open_path "$installation"
    refuse_open_path "$data" server
    [ "$(stat -c %d "$installation")" = "$(stat -c %d "$data")" ] || fail "$data must be on the same file system as $installation"
    refuse_links "$data" "${DATA_FILES[@]}" .env
    notes=$installation/oss-migration
    exec 9>"$installation/.oss-migration.lock"
    flock --wait "$LOCK_SECONDS" 9 || fail 'another move works on this installation'
    # Always the same name, so that nothing stays from an interrupted run.
    work=$installation/.oss-work
    docker ps --all --quiet --filter "label=$REHEARSAL_LABEL=$installation" | xargs --no-run-if-empty docker rm --force >/dev/null
    rm -rf "$work"
    mkdir "$work" "$work/look"
}
container_of() { compose ps --all --quiet "$1"; }
# Makes sure that both servers have a container, so that their options can be read. It starts nothing.
make_containers() {
    if [ -z "$(container_of hbbs)" ] || [ -z "$(container_of hbbr)" ]; then compose create hbbs hbbr >&2; fi
}
start_management() {
    compose up --detach --wait --wait-timeout "$HEALTHY_WITHIN_SECONDS" database management >&2 || fail 'the management service does not start'
}
import_devices() { # file with the list, further arguments
    compose exec -T management proteodesk-management import-devices "$owner" "${@:2}" <"$1"
}
working_folder() { inspect "$1" '{{.Config.WorkingDir}}'; }
# The servers read and write in their working folder. It must be the folder that gets the files.
check_mounts() {
    local program container folder
    for program in hbbs hbbr; do
        container=$(container_of "$program")
        folder=$(mounted_at "$container" "$data")
        [ -n "$folder" ] && [ "$folder" = "$(working_folder "$container")" ] || fail "$program of the installation does not work in $data"
    done
}
new_options() (
    options=() options_from=()
    read_container hbbs "$(container_of hbbs)" "$data"
    read_container hbbr "$(container_of hbbr)" "$data"
    effective_options
)
compare_options() { # file with the options of the old server
    local new differences
    new=$(new_options) || exit 1
    differences=$(diff --unchanged-line-format= --old-line-format='  old: %L' --new-line-format='  new: %L' "$1" - <<<"$new") || true
    [ -n "$differences" ] || return 0
    echo 'The new server has other start options than the old one:' >&2
    echo "$differences" >&2
    [ -n "$accept_options" ] || [ "$command" = rehearse ] ||
        fail 'clients would notice this. Change compose.yaml of the installation, or accept it with --accept-options'
}

tell_admission() {
    local variables
    variables=$(inspect "$(container_of hbbs)" '{{range .Config.Env}}{{println .}}{{end}}')
    if [[ $'\n'$variables == *$'\n'PROTEODESK_ADMISSION_URL=[!$'\n']* ]]; then
        echo 'Note: this hbbs asks the management service before each connection. Users must sign in, and need access to the device.'
    fi
}

# --- Rehearsal ---

rehearse() {
    local hbbs_container image line words=() mounts=() variables user folder began seconds
    open_source
    open_installation
    mkdir "$work/data"
    copy_source "$source" "$work/data" || fail "$source has no files of a server, or they change all the time"
    cp "$work/data/"* "$work/look/"
    survey "$work/look"
    [ ${#problems[@]} -eq 0 ] || fail "$(printf '%s. ' "${problems[@]}")"
    effective_options >"$work/options"
    device_rows "$work/look" >"$work/rows"
    device_list "$work/look" >"$work/list"
    make_containers
    check_mounts
    compare_options "$work/options"
    tell_admission
    start_management

    began=$SECONDS
    import_devices "$work/list" --check || fail 'the management service does not take the devices'
    seconds=$((SECONDS - began))

    # The new hbbs with the options it will have, but without a network, on a copy.
    hbbs_container=$(container_of hbbs)
    image=$(inspect "$hbbs_container" '{{.Image}}')
    user=$(inspect "$hbbs_container" '{{.Config.User}}')
    folder=$(working_folder "$hbbs_container")
    variables=$work/variables
    inspect "$hbbs_container" '{{range .Config.Env}}{{println .}}{{end}}' | grep . >"$variables"
    while IFS= read -r line; do words+=("${line#=}"); done < <(
        inspect "$hbbs_container" '{{range .Config.Entrypoint}}{{printf "=%s\n" .}}{{end}}{{range .Config.Cmd}}{{printf "=%s\n" .}}{{end}}' | grep '^='
    )
    while IFS= read -r line; do
        # A folder in memory has no source.
        [ "${line%%=*}" = "$folder" ] || [ -z "${line#*=}" ] || mounts+=(--volume "${line#*=}:${line%%=*}:ro")
    done < <(inspect "$hbbs_container" '{{range .Mounts}}{{printf "%s=%s\n" .Destination .Source}}{{end}}')
    chown -R --reference="$data" "$work/data"
    rehearsal=$(docker create --label "$REHEARSAL_LABEL=$installation" --network none ${mounts[@]+"${mounts[@]}"} --user "$user" --workdir "$folder" --volume "$work/data:$folder" --env-file "$variables" \
        --entrypoint "${words[0]}" "$image" "${words[@]:1}")
    docker start "$rehearsal" >/dev/null
    wait_for_server "$rehearsal"
    docker stop "$rehearsal" >/dev/null
    copy_source "$work/data" "$work/look" || fail 'cannot read the copy after the rehearsal'
    device_rows "$work/look" | all_there "$work/rows"
    echo "Rehearsal passed: $device_count devices and the key $server_public_key. Nothing was changed."
    echo "The import took $seconds seconds. The servers stand still for about this time plus their start."
}
# Waits until hbbs listens, with the key of the old server.
wait_for_server() { # container
    local since log
    since=$(inspect "$1" '{{.State.StartedAt}}')
    for _ in $(seq "$START_SECONDS"); do
        [ "$(inspect "$1" '{{.State.Running}}')" = true ] || break
        log=$(docker logs --since "$since" "$1" 2>&1)
        if [[ $log == *'Listening on tcp/udp'* ]]; then
            # Without a required key hbbs does not name it.
            [[ $log != *'Key: '* || $log == *"Key: $server_public_key"* ]] || fail 'the new hbbs uses another key'
            return 0
        fi
        sleep 1
    done
    docker logs --tail 5 "$1" >&2 || true
    fail 'the new hbbs does not start with the data of the old server'
}
# Every device of the old server is on the input, as it was. New ones may have come.
all_there() { # file with the lines from before
    local lost
    lost=$(LC_ALL=C sort | LC_ALL=C comm -13 - <(LC_ALL=C sort "$1") | wc -l)
    [ "$lost" = 0 ] || fail "$lost devices are missing or changed on the new server"
}

# --- Migration and way back ---

noted() { sed -n "s/^$1=//p" "$notes/state" 2>/dev/null || true; }
# The next step to do. The file changes in one move, so an interruption leaves the old or the new one.
note_step() {
    printf 'source=%s\nbackup=%s\nstep=%s\n' "$source" "$(sha256sum <"$backup/$SUMS")" "$1" >"$notes/state.partial"
    sync "$notes/state.partial"
    mv "$notes/state.partial" "$notes/state"
}
same_move() {
    [ "$(noted source)" = "$source" ] || fail "a move from $(noted source) has begun here. Finish it or take it back first"
    [ "$(noted backup)" = "$(sha256sum <"$backup/$SUMS")" ] || fail 'the move that has begun here uses another backup'
}
# The user of a server can swap any name in its folder. So these stay inside of it, and what comes from there or goes there is
# otherwise only in folders of root.
take_out() ( # folder of a server, folder of root
    mkdir -p "$2"
    enter "$1"
    refuse_links . "${DATA_FILES[@]}"
    for name in "${DATA_FILES[@]}"; do
        ! is_there "$name" || mv -T "$name" "$2/$name"
    done
    refuse_links "$2" "${DATA_FILES[@]}"
)
put_in() ( # folder of root, folder of a server
    enter "$2"
    for name in "${DATA_FILES[@]}"; do
        ! is_there "$1/$name" || mv -T "$1/$name" "$name"
    done
    sync --file-system .
)
# Replaces the files in the folder of a server with those of the backup.
put_files() ( # folder
    owner_of=$(stat -c %u:%g "$1")
    mapfile -t names < <(present_files "$backup/files")
    rm -rf "${work:?}/new"
    mkdir "$work/new"
    for name in "${names[@]}"; do
        cp "$backup/files/$name" "$work/new/$name"
        chmod 600 "$work/new/$name"
        chown "$owner_of" "$work/new/$name"
        sync "$work/new/$name"
    done
    enter "$1"
    refuse_links . "${DATA_FILES[@]}"
    rm -f -- "${DATA_FILES[@]}"
    put_in "$work/new" "$1"
    refuse_links . "${DATA_FILES[@]}"
    [ "$(sums_of .)" = "$(cat "$backup/files.sums")" ] || fail "the files in $1 are not those of the backup"
)
has_files() { # folder
    local name
    for name in "${DATA_FILES[@]}"; do ! is_there "$1/$name" || return 0; done
    return 1
}

migrate() {
    need_sqlite
    check_backup
    open_installation
    if [ -e "$notes/state" ]; then
        same_move
        case $(noted step) in
            done) echo "The move is already done: $device_count devices." && return 0 ;;
            back-*) fail 'the way back has begun. Finish it with the command "back"' ;;
        esac
    fi
    refuse_links "$source" "${DATA_FILES[@]}"
    refuse_running "$source"
    ! has_journal "$source" || fail 'the old server ran or changed after the backup. Make a new backup'
    [ "$(sums_of "$source")" = "$(cat "$backup/files.sums")" ] || fail 'the old server ran or changed after the backup. Make a new backup'
    make_containers
    check_mounts
    compare_options "$backup/options"
    start_management

    cp "$backup/files/"* "$work/look/"
    device_list "$work/look" >"$work/list"
    device_rows "$work/look" >"$work/rows"
    [ "$(wc -l <"$work/list")" = "$device_count" ] || fail 'the backup has another number of devices than it says'

    if [ ! -e "$notes/state" ]; then
        if [ -z "$replace" ]; then
            ! has_files "$data" || fail "$data already has a key pair or a database. --replace puts them aside"
            [ -z "$(compose ps --quiet --status running hbbs hbbr)" ] || fail 'hbbs or hbbr of the installation runs already. --replace stops them'
        fi
        import_devices "$work/list" --check >/dev/null || fail 'the management service does not take the devices'
        mkdir -p "$notes"
        note_step aside
    fi
    if [ "$(noted step)" = aside ]; then
        compose stop hbbs hbbr >&2
        take_out "$data" "$notes/before"
        note_step files
    fi
    if [ "$(noted step)" = files ]; then
        put_files "$data"
        note_step import
    fi
    if [ "$(noted step)" = import ]; then
        import_devices "$work/list"
        note_step start
    fi
    if [ "$(noted step)" = start ]; then
        compose up --detach hbbs hbbr >&2
        wait_for_server "$(container_of hbbs)"
        copy_source "$data" "$work/look" || fail 'the database of the new server changes all the time. Run this again later'
        [ "$(tr -d '[:space:]' <"$work/look/$SERVER_KEY.pub")" = "$server_public_key" ] || fail 'the key pair of the new server is not the old one'
        # Clients may already be back. They can change everything but the guid.
        query "$work/look" 'SELECT hex(guid) FROM peer' | all_there <(cut -d'|' -f1 "$work/rows")
        [ -n "$(compose ps --quiet --status running hbbr)" ] || fail 'hbbr of the installation does not run'
        note_step 'done'
    fi
    echo "Moved: $device_count devices and the key $server_public_key."
    tell_admission
    echo "The old server is unchanged in $source. It must not start while the new one runs, also not after a restart of this computer."
}

# Whether the old server can start with the files that are there. It may have run after the move.
source_works() {
    local usable=''
    [ -z "$(running_on "$source")" ] || fail 'the old server runs already'
    if [ -d "$source" ] && copy_source "$source" "$work/look"; then
        survey "$work/look"
        if [ ${#problems[@]} -eq 0 ] && [ "$server_public_key" = "$(entry public_key)" ] && [ "$device_count" -ge "$(entry devices)" ]; then usable=yes; fi
    fi
    [ -n "$usable" ]
}

take_back() {
    local container finished
    need_sqlite
    check_backup
    open_installation
    if [ ! -e "$notes/state" ]; then
        finished=$(find "$installation" -maxdepth 1 -name 'oss-migration.back.*' | wc -l)
        [ "$finished" -gt 0 ] || fail 'there is no move to take back'
        echo 'The way back is already done.'
        return 0
    fi
    same_move
    for container in "${start[@]}"; do
        inspect "$container" '{{.Id}}' >/dev/null || fail "there is no container $container"
    done
    [ ! -e "$source" ] || refuse_links "$source" "${DATA_FILES[@]}"
    if [ "$(noted step)" != back-start ]; then
        if ! source_works; then
            [ ! -e "$source" ] || refuse_open_path "$source" server
            [ -n "$replace" ] || fail "the files in $source are not usable. --replace writes those of the backup there and keeps the present ones"
            case $(noted step) in back-*) ;; *) note_step back-source ;; esac
        fi
        if [ "$(noted step)" = back-source ]; then
            make_folder "$source"
            # Only the files from before the first try are worth keeping.
            if [ ! -e "$notes/source" ]; then
                take_out "$source" "$notes/source.partial"
                mv -T "$notes/source.partial" "$notes/source"
            fi
            put_files "$source"
        fi
        case $(noted step) in back-restore) ;; *) note_step back-aside ;; esac
    fi
    if [ "$(noted step)" = back-aside ]; then
        compose stop hbbs hbbr >&2
        take_out "$data" "$notes/after"
        note_step back-restore
    fi
    if [ "$(noted step)" = back-restore ]; then
        [ ! -d "$notes/before" ] || put_in "$notes/before" "$data"
        note_step back-start
    fi
    for container in "${start[@]}"; do
        docker start "$container" >/dev/null || fail "the container $container does not start"
    done
    mv -T "$notes" "$notes.back.$(date -u +%Y%m%dT%H%M%SZ)"
    echo "Back: hbbs and hbbr of the installation stand still, and the old server in $source has its data."
    [ ${#start[@]} -gt 0 ] || echo 'Start the old server now.'
    echo 'Devices that came after the move register again by themselves. The management service keeps the imported devices, unverified.'
}

case $command in
    backup) make_backup ;;
    rehearse) rehearse ;;
    migrate) migrate ;;
    back) take_back ;;
esac
