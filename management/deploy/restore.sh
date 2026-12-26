#!/usr/bin/env bash
# Restores a backup of backup.sh into an empty environment, or with --replace over an installation that is in use.
# It checks the backup before it writes. When a later step fails, the environment is again as it was before.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

usage() {
    cat >&2 <<'END'
usage: restore.sh --backup FOLDER --installation FOLDER [--sealing-key FILE] [--replace]

  --backup        folder that backup.sh made
  --installation  folder for the restored server, empty or not there yet
  --sealing-key   the key for secrets that belongs to this backup
  --replace       replace an installation that is in use. Its files and its database are kept under another name
END
    exit 2
}

backup='' installation='' key_file='' replace=''
while [ $# -gt 0 ]; do
    if [ "$1" = --replace ]; then
        replace=yes
        shift
        continue
    fi
    [ $# -ge 2 ] || usage
    case $1 in
    --backup) backup=$2 ;;
    --installation) installation=$2 ;;
    --sealing-key) key_file=$2 ;;
    *) usage ;;
    esac
    shift 2
done
[ -n "$backup" ] && [ -n "$installation" ] || usage
need_root
umask 077

# What was ended or used up after the backup must not come back. When the replaced database cannot tell which API
# tokens and recovery codes still work, none of them does. The same as in the update helper (server_update/compose.rs).
END_ACCESS=$(cat <<'END'
set -e
present() { psql -Xqc "COPY ($1) TO STDOUT" -U "$POSTGRES_USER" -d "$POSTGRES_DB" || true; }
{
    cat <<'SQL'
CREATE TEMP TABLE present_tokens (id uuid);
CREATE TEMP TABLE present_codes (user_id uuid, code_hash bytea);
COPY present_tokens FROM STDIN;
SQL
    present 'SELECT id FROM api_tokens WHERE revoked_at IS NULL'
    cat <<'SQL'
\.
COPY present_codes FROM STDIN;
SQL
    present 'SELECT user_id, code_hash FROM recovery_codes'
    cat <<'SQL'
\.
DELETE FROM sessions;
DELETE FROM sign_in_steps;
DELETE FROM sign_in_flows;
DELETE FROM one_time_codes;
DELETE FROM recovery_codes WHERE (user_id, code_hash) NOT IN (SELECT user_id, code_hash FROM present_codes);
UPDATE api_tokens SET revoked_at = now() WHERE revoked_at IS NULL AND id NOT IN (SELECT id FROM present_tokens);
SQL
} | psql -Xq -v ON_ERROR_STOP=1 --single-transaction -U "$POSTGRES_USER" -d "$1" -f -
END
)
# A volume that was in use has the password from before, and the restored settings have the one of the backup.
SWAP=$(cat <<'END'
set -e
dropdb --if-exists --force -U "$POSTGRES_USER" proteodesk_replaced
psql -Xq -v ON_ERROR_STOP=1 -v name="$POSTGRES_DB" -v user="$POSTGRES_USER" -v restored="$1" \
    --single-transaction -U "$POSTGRES_USER" -d template1 -f - <<'SQL'
\set password `cat "${POSTGRES_PASSWORD_FILE:-/dev/null}"; printf %s "${POSTGRES_PASSWORD:-}"`
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = :'name' \g /dev/null
ALTER ROLE :"user" PASSWORD :'password';
ALTER DATABASE :"name" RENAME TO proteodesk_replaced;
ALTER DATABASE :"restored" RENAME TO :"name";
SQL
END
)
READY=$(cat <<'END'
pg_isready -qh 127.0.0.1 -U "$POSTGRES_USER"
END
)

for name in "${BACKUP_FILES[@]}" "$SUMS"; do
    [ -f "$backup/$name" ] || fail "the backup is not complete: $name is missing"
done
[ "$(awk '{ print $2 }' "$backup/$SUMS")" = "$(printf '%s\n' "${BACKUP_FILES[@]}")" ] || fail "the backup is not complete: $SUMS does not list its files"
(cd "$backup" && sha256sum --check --strict --status "$SUMS") || fail 'the backup is damaged or was changed: a checksum is wrong'
of_backup() { sed -n "s/^$1=//p" "$backup/manifest"; }
[ "$(of_backup format)" = "$FORMAT" ] || fail "this program cannot read format $(of_backup format) of the backup"

read -ra keys <<<"$(of_backup sealing_keys)"
owner=$(of_backup sealing_key_owner)
if [ ${#keys[@]} -gt 0 ]; then
    [ -n "$key_file" ] || fail "this backup needs its key for secrets (${keys[*]}). Name the file with --sealing-key"
    [ -f "$key_file" ] || fail "the key for secrets is missing: there is no file $key_file"
    given=$(key_ids "$key_file") && [ -n "$given" ] || fail "$key_file is not a key file"
    for id in "${keys[@]}"; do
        grep -qxF "$id" <<<"$given" || fail "$key_file does not belong to this backup: it does not have the key $id"
    done
    [[ $owner =~ ^[0-9]+:[0-9]+$ ]] || fail 'the backup does not name the owner of the key for secrets'
elif [ -n "$key_file" ]; then
    fail 'this backup has no key for secrets. Leave out --sealing-key'
fi

installation=$(realpath -m "$installation")
[ ! -e "$installation" ] || [ -d "$installation" ] || fail "$installation is not a folder"
stage=$(mktemp -d)
# With the same folder name Compose finds the same project name.
settings=$stage/project/$(basename "$installation")
former=$installation.replaced-$(date -u +%Y%m%dT%H%M%SZ)
restored=proteodesk_restored
used=''
state=checking
go_back() {
    echo 'The restore did not work. Going back to the state from before.' >&2
    if [ "$state" = installed ]; then
        # Without --replace nothing of this project was there, so its volumes are from this run.
        if [ -n "$used" ]; then compose down >&2 || true; else compose down --volumes >&2 || true; fi
        for name in "${PARTS[@]}"; do rm -rf "${installation:?}/${name:?}"; done
        [ -n "$used" ] || rmdir "$installation" 2>/dev/null || true
    fi
    [ -d "$former" ] || return 0
    for name in "${PARTS[@]}"; do
        [ ! -e "$former/$name" ] || mv "$former/$name" "$installation/$name"
    done
    rmdir "$former"
    [ ! -e "$installation/compose.yaml" ] || compose up --detach >&2 || echo 'error: the installation from before does not start' >&2
}
finish() {
    code=$?
    trap - EXIT
    rm -rf "${stage:?}"
    if [ "$code" != 0 ]; then
        case $state in
        moving | installed) go_back ;;
        swapped)
            echo "error: the data is restored, but the server does not work yet. See: docker compose --project-directory $installation logs" >&2
            [ -z "$used" ] || echo "The files from before are in $former, the database from before is proteodesk_replaced." >&2
            ;;
        esac
    fi
    exit "$code"
}
trap finish EXIT
trap 'exit 130' INT TERM HUP

mkdir -p "$settings"
listed=$(tar --list --file "$backup/files.tar")
for name in compose.yaml .env images.env; do
    ! grep -qxF "$name" <<<"$listed" || tar --extract --file "$backup/files.tar" -C "$settings" "$name"
done
project=$(compose_in "$settings" config --no-env-resolution 2>"$stage/problem" | sed -n 's/^name: //p') ||
    fail "the backup has no usable compose.yaml: $(cat "$stage/problem")"
[ -n "$project" ] || fail 'the backup has no usable compose.yaml'
of_project=label=com.docker.compose.project=$project
if [ -n "$(ls -A "$installation" 2>/dev/null)" ]; then
    used="the folder $installation is not empty"
elif [ -n "$(docker ps --all --quiet --filter "$of_project")$(docker volume ls --quiet --filter "$of_project")" ]; then
    used="the Compose project $project already has containers or volumes"
fi
[ -z "$used" ] || [ -n "$replace" ] || fail "$used. Nothing was changed. To replace what is there, add --replace"

mkdir -p "$installation"
if [ -n "$used" ]; then
    state=moving
    mkdir "$former"
    [ ! -e "$installation/compose.yaml" ] || compose down >&2
    for name in "${PARTS[@]}"; do
        [ ! -e "$installation/$name" ] || mv "$installation/$name" "$former/$name"
    done
fi
state=installed
tar --extract --preserve-permissions --numeric-owner --file "$backup/files.tar" -C "$installation"
if [ ${#keys[@]} -gt 0 ]; then
    mkdir -p "$installation/$(dirname "$SEALING_KEY")"
    install -m 600 -o "${owner%:*}" -g "${owner#*:}" "$key_file" "$installation/$SEALING_KEY"
fi

compose up --detach database >&2
ready=''
for _ in $(seq "$DATABASE_WITHIN_SECONDS"); do
    if in_database "$READY" </dev/null 2>/dev/null; then
        ready=yes
        break
    fi
    sleep 1
done
[ -n "$ready" ] || fail 'the database does not start'
if [ -z "$used" ]; then
    tables=$(in_database "$TABLES" </dev/null)
    [ "$tables" = 0 ] || fail 'the database already has tables. To replace what is there, add --replace'
fi
in_database "$LOAD" "$restored" <"$backup/database.dump" >&2
in_database "$ROW_COUNTS" "$restored" </dev/null | cmp - "$backup/row-counts" >&2 || fail 'the database does not have the rows that the backup lists'
[ -z "$used" ] || in_database "$END_ACCESS" "$restored" </dev/null >&2
in_database "$SWAP" "$restored" </dev/null >&2
state=swapped
[ -n "$used" ] || in_database "$DROP" proteodesk_replaced </dev/null >&2
compose up --detach --wait --wait-timeout "$HEALTHY_WITHIN_SECONDS" >&2

echo "Restored: $installation, from the backup of $(of_backup created)"
[ -z "$used" ] || echo "The files from before are in $former, the database from before is proteodesk_replaced. Delete both when you no longer need them."
