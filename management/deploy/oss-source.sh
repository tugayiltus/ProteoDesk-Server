# shellcheck shell=bash
# What oss-inventory.sh and oss-migrate.sh share, on top of recovery.sh. Not a program of its own.
# The source is the folder in which a RustDesk server keeps its key pair and its database. Nothing here writes to it.

DATABASE_FILE=db_v2.sqlite3
SOURCE_FILES=("$SERVER_KEY" "$SERVER_KEY.pub" "$DATABASE_FILE" "$DATABASE_FILE-wal")
# All that SQLite can have beside the database.
DATA_FILES=("${SOURCE_FILES[@]}" "$DATABASE_FILE-journal" "$DATABASE_FILE-shm")
# The version that the tests move. Others have the same files, but nobody tried them.
TESTED_VERSION=1.1.16
PEER_COLUMNS='guid id uuid pk created_at user status note info'
declare -A SHORT_OPTIONS=([b]=bind [c]=config [k]=key [M]=rmem [p]=port [r]=relay-servers [R]=rendezvous-servers [s]=serial [u]=software-url)
KNOWN_OPTIONS=' always-use-relay bind config db-url downgrade-start-check downgrade-threshold key limit-speed mask max-database-connections max-message-kb max-punch-requests port relay-regions relay-servers rendezvous-servers rmem serial single-bandwidth software-url test-hbbs total-bandwidth '
# What clients notice. The new server must have the same values.
COMPARED_OPTIONS=(hbbs:port hbbs:relay-servers hbbs:relay-regions hbbs:key hbbs:always-use-relay hbbs:mask hbbr:port hbbr:key
    hbbr:limit-speed hbbr:single-bandwidth hbbr:total-bandwidth hbbr:downgrade-threshold hbbr:downgrade-start-check)
SECRET_KEY_BYTES=64
# The first one with the option -safe.
SQLITE_VERSION=3.37
# Above the numbers that systems give to accounts and containers. Each run starts at another one.
FIRST_LOOK_USER=2000000000
LAST_LOOK_USER=2100000000
LOOK_USER_STEP=5000000
look_user=''
# Folders with a database for this user, each with the process that made it.
LOOKS=/run/proteodesk-look
# How long the program of the old server may take to tell its version.
PROGRAM_SECONDS=10
VERSION_BYTES=4096
COPY_ATTEMPTS=10

declare -A options=()     # "hbbs:port" and so on, only what somebody set
declare -A options_from=() # hbbs and hbbr, when their options are known
version=unknown
server_public_key=''
container_folder='' # the source as the server in the container sees it
device_count=0
problems=()

# The user of a server can write in its folder, and these programs run as root. So a name in there can be a trap: a link to a
# file that this user must not read or change. Nothing here follows a link in such a folder or writes through a name in it.
is_there() { [ -e "$1" ] || [ -L "$1" ]; }
refuse_links() { # folder, names...
    local folder=$1 name
    shift
    for name in "$@"; do
        ! is_there "$folder/$name" || { [ ! -L "$folder/$name" ] && [ -f "$folder/$name" ]; } ||
            fail "$folder/$name is a link or not a regular file. Nothing goes through it"
    done
}
# Root writes only below folders that nobody else can change. Otherwise somebody could put another folder in the place of the
# right one. In a folder with the sticky bit, such as /tmp, nobody can move what belongs to root, so there the next one must.
# The programs resolve each path once, at their start. A path that is no longer the same has got a link since then.
refuse_open_path() { # path without links, "server" when the last folder may belong to the user of a server
    local folder=/ rest=${1#/} owner writable sticky='' part
    [ "$(realpath -m "$1")" = "$1" ] || fail "a part of the path $1 is a link. Nothing goes through it"
    while [ -L "$folder" ] || [ -e "$folder" ]; do
        [ ! -L "$folder" ] || fail "$folder is a link. Nothing goes through it"
        owner=$(stat -c %u "$folder")
        writable=$(find "$folder" -maxdepth 0 -perm /022)
        if [ -z "$rest" ] && [ "${2:-}" = server ]; then
            [ -n "$sticky" ] || return 0
            writable=''
        fi
        sticky=''
        if [ -n "$writable" ] && [ -n "$rest" ] && [ -k "$folder" ]; then sticky=yes writable=''; fi
        if [ "$owner" != 0 ] || [ -n "$writable" ]; then
            fail "others than root can change the folder $folder. Correct it with 'chown root $folder' and 'chmod go-w $folder', or use another place"
        fi
        [ -n "$rest" ] || return 0
        part=${rest%%/*}
        rest=${rest#"$part"} rest=${rest#/}
        folder=${folder%/}/$part
    done
}
make_folder() { # path without links: with all that is missing above it
    refuse_open_path "$1"
    mkdir -p "$1"
    refuse_open_path "$1"
}
# Goes into the folder of a server, which belongs to its user. Afterwards only names without a folder are safe to change.
enter() { # path without links
    local checked
    refuse_open_path "$1" server
    checked=$(stat -c '%u %d:%i' "$1")
    cd -P "$1"
    [ "$(pwd -P)" = "$1" ] && [ "$(stat -c '%u %d:%i' .)" = "$checked" ] || fail "somebody changed $1 meanwhile"
}
# SQLite follows this file to others and can delete them. A server that was stopped leaves none.
has_journal() { [ -s "$1/$DATABASE_FILE-journal" ]; } # folder

present_files() { # folder
    local name
    for name in "${SOURCE_FILES[@]}"; do
        [ ! -e "$1/$name" ] || echo "$name"
    done
}
sums_of() { # folder
    local names
    mapfile -t names < <(present_files "$1")
    [ ${#names[@]} -gt 0 ] || return 1
    (cd "$1" && sha256sum -- "${names[@]}")
}

# Only root can open the folder that gets the copy. Copies the files of a server that may be running: again, until nothing changed meanwhile.
copy_source() { # from, to
    local before names
    for _ in $(seq "$COPY_ATTEMPTS"); do
        refuse_links "$1" "${SOURCE_FILES[@]}"
        mapfile -t names < <(present_files "$1")
        (cd "$2" && rm -f -- "${SOURCE_FILES[@]}")
        if ! has_journal "$1" && before=$(sums_of "$1" 2>/dev/null) && (cd "$1" && cp -R --no-dereference -- "${names[@]}" "$2/" 2>/dev/null) &&
            refuse_links "$2" "${SOURCE_FILES[@]}" && [ "$(sums_of "$2")" = "$before" ] && [ "$(sums_of "$1" 2>/dev/null)" = "$before" ] && ! has_journal "$1"; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# The processes that work in the folder or have its database open, also those in containers.
running_on() { # folder
    local process name
    {
        for name in "$DATABASE_FILE" "$DATABASE_FILE-wal"; do
            [ ! -e "$1/$name" ] || find -L /proc/[0-9]*/fd -maxdepth 1 -samefile "$1/$name" 2>/dev/null || true
        done
        find -L /proc/[0-9]*/cwd -maxdepth 0 -samefile "$1" 2>/dev/null || true
    } | cut -d/ -f3 | sort -un | while read -r process; do
        name=$(cat "/proc/$process/comm" 2>/dev/null) || continue
        # A shell in the folder does no harm. A program that has the database open does.
        if [[ $name =~ ^hbb[sr]$ ]] || [ -n "$(find -L "/proc/$process/fd" -maxdepth 1 -samefile "$1/$DATABASE_FILE" 2>/dev/null)" ]; then
            echo "$name ($process)"
        fi
    done
}
refuse_running() { # folder
    local running
    running=$(running_on "$1" | paste -sd ' ' -)
    [ -z "$running" ] || fail "a running server uses $1: $running. Stop hbbs and hbbr of the old server first"
}

# The public half of a private key in Base64 on the input. Fails for anything else.
public_half() {
    local text
    text=$(tr -d '[:space:]')
    [ "$(base64 -d <<<"$text" 2>/dev/null | wc -c)" = "$SECRET_KEY_BYTES" ] || return 1
    base64 -d <<<"$text" | tail -c 32 | base64 -w 0
}
# The database can come from anybody. So nothing in it may run a function that reaches out of it, and the program that reads it
# has no rights and sees only a copy without the keys.
query() ( # folder with a copy, SQL
    files=("$1/$DATABASE_FILE")
    [ ! -f "$1/$DATABASE_FILE-wal" ] || files+=("$1/$DATABASE_FILE-wal")
    look=$(mktemp -d "$LOOKS.$$.XXXXXX") || exit 1
    trap 'rm -rf "${look:?}"' EXIT
    # Only root can open the folder, so the copy covers it for this one program.
    mkdir "$look/copy" && cp -- "${files[@]}" "$look/copy/" && chown -R "$look_user:$look_user" "$look/copy" &&
        unshare --mount sh -euc 'mount --bind "$1/copy" "$1"; cd "$1"; shift; exec "$@"' sh "$look" \
            setpriv --reuid "$look_user" --regid "$look_user" --clear-groups --no-new-privs env -i "PATH=$PATH" \
            sqlite3 -safe -init /dev/null -batch -noheader -bail "$DATABASE_FILE" "PRAGMA trusted_schema=OFF; $2"
)
# A user and group without an account and without a process, so that nothing else has the rights of sqlite3.
choose_look_user() {
    local used candidate
    # A process can end meanwhile.
    used=$({ cat /proc/[0-9]*/status 2>/dev/null || true; } | awk '/^[UG]id:/ { for (field = 2; field <= 5; field++) print $field }')
    for ((candidate = FIRST_LOOK_USER + $$; candidate < LAST_LOOK_USER; candidate += LOOK_USER_STEP)); do
        if ! getent passwd "$candidate" >/dev/null && ! getent group "$candidate" >/dev/null && ! grep -qx "$candidate" <<<"$used"; then
            look_user=$candidate
            return 0
        fi
    done
    fail "all users that sqlite3 could run as are in use ($FIRST_LOOK_USER to $LAST_LOOK_USER)"
}
# What runs that were killed left behind.
remove_old_looks() {
    local look process
    for look in "$LOOKS".*; do
        process=${look#"$LOOKS".}
        [ ! -d "$look" ] || [ -d "/proc/${process%%.*}" ] || rm -rf "${look:?}"
    done
}
# What hbbs never makes: views, triggers and other tables, which could run something when they are read.
foreign_parts() { # folder with a copy
    query "$1" "SELECT count(*) FROM sqlite_schema WHERE type NOT IN ('table', 'index') OR (type = 'table' AND substr(name, 1, 7) <> 'sqlite_'
        AND (name <> 'peer' OR upper(substr(sql, 1, 12)) <> 'CREATE TABLE'))"
}
count_of() { query "$1" "SELECT count(*) FROM peer WHERE $2"; }

# One line for each device, as "import-devices" of the management service reads it.
device_list() { # folder with a copy
    query "$1" "SELECT hex(id) || '|' || hex(uuid) || '|' || CAST(max(0, min(coalesce(strftime('%s', created_at), 0) + 0, 4294967295)) AS INTEGER) FROM peer ORDER BY guid"
}
# What makes a device the same one for its clients: without the time and the address, which change.
device_rows() { # folder with a copy
    query "$1" "SELECT hex(guid) || '|' || hex(id) || '|' || hex(uuid) || '|' || hex(pk) FROM peer ORDER BY guid"
}

# Looks at a copy of the files. Sets server_public_key and device_count, and problems to what stands against a move.
survey() { # folder with a copy
    local half columns foreign
    problems=()
    if [ ! -f "$1/$SERVER_KEY" ] || [ ! -f "$1/$SERVER_KEY.pub" ]; then
        problems+=("the key pair ($SERVER_KEY and $SERVER_KEY.pub) is not complete")
    else
        server_public_key=$(tr -d '[:space:]' <"$1/$SERVER_KEY.pub")
        half=$(public_half <"$1/$SERVER_KEY") || half=''
        [ -n "$half" ] || problems+=("$SERVER_KEY is not a private key of a RustDesk server")
        [ -z "$half" ] || [ "$half" = "$server_public_key" ] || problems+=("$SERVER_KEY.pub does not belong to $SERVER_KEY")
    fi
    if [ ! -f "$1/$DATABASE_FILE" ]; then
        problems+=("there is no database ($DATABASE_FILE)")
    elif ! foreign=$(foreign_parts "$1" 2>/dev/null); then
        problems+=("the database ($DATABASE_FILE) is damaged")
    elif [ "$foreign" != 0 ]; then
        problems+=("the database has views, triggers or tables that no RustDesk server makes")
    elif [ "$(query "$1" 'PRAGMA integrity_check' 2>&1)" != ok ]; then
        problems+=("the database ($DATABASE_FILE) is damaged")
    else
        columns=$(query "$1" "SELECT group_concat(name, ' ') FROM (SELECT name FROM pragma_table_info('peer') ORDER BY cid)")
        if [ "$columns" = "$PEER_COLUMNS" ]; then
            device_count=$(query "$1" 'SELECT count(*) FROM peer')
        else
            problems+=("the table of the devices is not the one of version $TESTED_VERSION")
        fi
    fi
    if [ "$(key_kind hbbs)" = other ] || [ "$(key_kind hbbr)" = other ]; then
        problems+=("the start options name another key than the one in $SERVER_KEY. Only a key in the file can move")
    fi
    [ -z "${options[hbbs:db-url]:-}" ] || [ "$(basename "${options[hbbs:db-url]}")" = "$DATABASE_FILE" ] ||
        problems+=('DB_URL names another database than the one in this folder')
}

# What the key option means. The option can be a private key, so nothing prints its value.
key_kind() { # hbbs or hbbr
    local value=${options[$1:key]:-}
    case $value in
        '') echo 'not required' ;;
        - | _ | "$server_public_key") echo required ;;
        *) if [ "$(public_half <<<"$value")" = "$server_public_key" ]; then echo required; else echo other; fi ;;
    esac
}

set_option() { # hbbs or hbbr, name in any of its forms, value
    local name=${2,,}
    name=${name//_/-}
    [[ $KNOWN_OPTIONS == *" $name "* ]] || return 1
    options[$1:$name]=$3
}
# hbbr takes the port of hbbs from there and adds one.
set_variable() { # hbbs or hbbr, name, value
    if [ "$1:${2^^}" = hbbr:PORT ]; then
        [[ $3 =~ ^[1-9][0-9]{0,4}$ ]] || return 0
        set_option hbbr port "$(($3 + 1))"
    else
        set_option "$@"
    fi
}
read_arguments() { # hbbs or hbbr, arguments...
    local program=$1 argument name value
    shift
    while [ $# -gt 0 ]; do
        argument=$1
        shift
        case $argument in
            --*=*) name=${argument#--} value=${argument#*=} name=${name%%=*} ;;
            --*) name=${argument#--} value=${1-} && shift $(($# > 0)) ;;
            -?) name=${SHORT_OPTIONS[${argument:1}]:-} value=${1-} && shift $(($# > 0)) ;;
            -?*) name=${SHORT_OPTIONS[${argument:1:1}]:-} value=${argument:2} value=${value#=} ;;
            # It may be a key, so the message does not repeat it.
            *) fail "$program has an argument that is not an option" ;;
        esac
        set_option "$program" "$name" "$value" || fail "$program has an option that no RustDesk server knows"
    done
}
# Settings from a file. The names that nobody knows go to unknown_names.
unknown_names=()
read_settings() { # hbbs or hbbr, file
    local line name value
    while IFS= read -r line || [ -n "$line" ]; do
        line=${line%$'\r'}
        [[ $line =~ ^[[:space:]]*([A-Za-z0-9_-]+)[[:space:]]*[=:][[:space:]]*(.*[^[:space:]])?[[:space:]]*$ ]] || continue
        name=${BASH_REMATCH[1]} value=${BASH_REMATCH[2]}
        [[ ! $value =~ ^\"(.*)\"$ && ! $value =~ ^\'(.*)\'$ ]] || value=${BASH_REMATCH[1]}
        set_variable "$1" "$name" "$value" || unknown_names+=("$name")
    done <"$2"
}

# The options as the server sees them. A later one replaces an earlier one: environment, .env, --config, arguments.
read_options() { # hbbs or hbbr, folder, file with the environment, arguments...
    local program=$1 folder=$2 environment=$3 name value config
    local -A given=()
    shift 3
    read_arguments "$program" "$@"
    for name in "${!options[@]}"; do
        [[ $name != "$program":* ]] || { given[$name]=${options[$name]} && unset "options[$name]"; }
    done
    while IFS='=' read -r name value; do
        [ -z "$name" ] || set_variable "$program" "$name" "$value" || true
    done <"$environment"
    [ ! -f "$folder/.env" ] || read_settings "$program" "$folder/.env"
    config=${given[$program:config]:-}
    if [ -n "$config" ]; then
        case $config in
            "${container_folder:-$folder}"/*) config=$folder/${config#"${container_folder:-$folder}"/} ;;
            /*) [ -z "$container_folder" ] || fail "--config of $program names a file outside of the folder of the server" ;;
            *) config=$folder/$config ;;
        esac
        [ -f "$config" ] && [ ! -L "$config" ] || fail "cannot read the file that --config of $program names"
        read_settings "$program" "$config"
    fi
    for name in "${!given[@]}"; do options[$name]=${given[$name]}; done
    options_from[$program]=yes
}

# Every value on a line of its own that begins with "=", so that an empty one is not lost.
inspect() { # container, template for one value of a list
    docker inspect --type container --format "$2" "$1" 2>/dev/null
}
# Where a container has a folder of this computer. Nothing if it does not have it.
mounted_at() { # container, folder
    local line
    while IFS= read -r line; do
        [ ! "${line#*=}" -ef "$2" ] || { echo "${line%%=*}" && return 0; }
    done < <(inspect "$1" '{{range .Mounts}}{{printf "%s=%s\n" .Destination .Source}}{{end}}')
}
read_container() { # hbbs or hbbr, container, folder
    local program=$1 container=$2 folder=$3 line words=() found='' environment mounted
    inspect "$container" '{{.Id}}' >/dev/null || fail "there is no container $container"
    while IFS= read -r line; do
        line=${line#=}
        if [ -n "$found" ]; then words+=("$line"); elif [ "${line##*/}" = "$program" ]; then found=yes; fi
    done < <(inspect "$container" '{{range .Config.Entrypoint}}{{printf "=%s\n" .}}{{end}}{{range .Config.Cmd}}{{printf "=%s\n" .}}{{end}}' | grep '^=')
    [ -n "$found" ] || fail "the container $container does not start $program itself. Name its options with --$program-options"
    mounted=$(mounted_at "$container" "$folder")
    [ -n "$mounted" ] || fail "the container $container does not use $folder"
    environment=$(mktemp)
    inspect "$container" '{{range .Config.Env}}{{println .}}{{end}}' >"$environment"
    container_folder=$mounted
    read_options "$program" "$folder" "$environment" ${words[@]+"${words[@]}"}
    container_folder=''
    rm -f "$environment"
    [ "$program" = hbbr ] || version=$(version_of docker run --rm --network none --entrypoint hbbs "$(inspect "$container" '{{.Image}}')")
}
# The program of the old server may belong to its user, so it gets no rights, no network, no terminal and no sight of other
# processes. "timeout" is the first process in there and keeps the rights of root: when it ends, nothing of the program stays.
run_without_rights() { # command...
    unshare --net --ipc --pid --fork --kill-child --mount-proc timeout --signal=KILL "$PROGRAM_SECONDS" setsid --wait \
        setpriv --reuid "$look_user" --regid "$look_user" --clear-groups --no-new-privs env -i "PATH=$PATH" "$@" </dev/null
}
version_of() { # command...
    local text
    text=$("$@" --version 2>/dev/null | head -c "$VERSION_BYTES") || text=''
    [[ $text =~ ([0-9]+\.[0-9]+\.[0-9]+) ]] && echo "${BASH_REMATCH[1]}" || echo unknown
}

# One line for each option that clients notice, in a form that can be compared.
effective_options() {
    local name program value
    for name in "${COMPARED_OPTIONS[@]}"; do
        program=${name%%:*}
        value=${options[$name]:-}
        case $name in
            hbbs:port) value=${value:-21116} ;;
            hbbr:port) value=${value:-21117} ;;
            *:key) value=$(key_kind "$program") ;;
            hbbs:always-use-relay) if [ "${value^^}" = Y ]; then value=Y; else value=N; fi ;;
            hbbs:relay-servers) value=${value//:21117/} value=${value// /} ;;
        esac
        [ -n "${options_from[$program]:-}" ] || value='not known'
        echo "$name=$value"
    done
}

SOURCE_USAGE=$(cat <<'END'
  --source          folder of the RustDesk server with id_ed25519 and db_v2.sqlite3
  --hbbs, --hbbr    containers of the RustDesk server. The scripts read the start options and the version from them
  --hbbs-options, --hbbr-options
                    the start options as one text, for a server without containers: '-r relay.example.com -k _'
  --hbbs-program    the program hbbs of a server without containers, only to ask for its version
END
)
source='' hbbs='' hbbr='' hbbs_options='' hbbr_options='' hbbs_program=''
source_option() { # name, value
    case $1 in
        --source) source=$2 ;;
        --hbbs) hbbs=$2 ;;
        --hbbr) hbbr=$2 ;;
        --hbbs-options) hbbs_options=$2 options_from[hbbs]=yes ;;
        --hbbr-options) hbbr_options=$2 options_from[hbbr]=yes ;;
        --hbbs-program) hbbs_program=$2 ;;
        *) return 1 ;;
    esac
}
need_sqlite() {
    local answer
    command -v sqlite3 >/dev/null || fail 'the program sqlite3 is missing. Install it with the package manager of this computer'
    answer=$(sqlite3 -safe :memory: 'SELECT 1' 2>/dev/null) || answer=''
    [ "$answer" = 1 ] || fail "this sqlite3 has no safe mode for foreign databases. Version $SQLITE_VERSION or later is needed"
    command -v setpriv >/dev/null && command -v unshare >/dev/null || fail 'the programs setpriv and unshare are missing. They are a part of util-linux'
    choose_look_user
    remove_old_looks
}
open_source() {
    local program words container
    need_sqlite
    [ -d "$source" ] || fail "there is no folder $source"
    refuse_links "$source" "${DATA_FILES[@]}" .env
    ! has_journal "$source" || fail "$source/$DATABASE_FILE-journal shows a change that did not end. Start hbbs of the old server, stop it cleanly and try again"
    for program in hbbs hbbr; do
        container=${!program}
        if [ -n "$container" ]; then
            read_container "$program" "$container" "$source"
        elif [ -n "${options_from[$program]:-}" ]; then
            words=${program}_options
            read -ra words <<<"${!words}"
            read_options "$program" "$source" /dev/null ${words[@]+"${words[@]}"}
        fi
    done
    [ -z "$hbbs_program" ] || version=$(version_of run_without_rights "$(realpath "$hbbs_program")")
}
