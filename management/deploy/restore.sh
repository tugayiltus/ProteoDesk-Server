#!/usr/bin/env bash
# Restores a backup of backup.sh into an empty environment, or with --replace over an installation that is in use.
# It checks the backup before it writes. When a later step fails, the environment is again as it was before.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=recovery.sh
. "$here/recovery.sh"

usage() {
    cat >&2 <<'END'
usage: restore.sh --backup FOLDER --installation FOLDER [--sealing-key FILE] [--replace] [--keep-access]

  --backup        folder that backup.sh made
  --installation  folder for the restored server, empty or not there yet
  --sealing-key   the key for secrets that belongs to this backup
  --replace       replace an installation that is in use. Its files and its database are kept under another name
  --keep-access   keep the sessions, API tokens and codes of the backup, also those that were ended or used after it
END
    exit 2
}

backup='' installation='' key_file='' replace='' keep_access=''
while [ $# -gt 0 ]; do
    case $1 in
    --replace) replace=yes ;;
    --keep-access) keep_access=yes ;;
    *) false ;;
    esac && { shift; continue; }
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

# What was ended or used up after the backup must not come back. Only the replaced database can tell which API tokens
# and recovery codes still work. Without one ($2 is empty) none of them does.
END_ACCESS=$(cat <<'END'
set -e
# A list that cannot be read ends in a line that is not valid, so nothing is changed.
present() { [ -z "$KNOWN" ] || psql -Xq -v ON_ERROR_STOP=1 -c "COPY ($1) TO STDOUT" -U "$POSTGRES_USER" -d "$POSTGRES_DB" || echo unreadable; }
KNOWN=$2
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
DELETE FROM device_challenges;
DELETE FROM recovery_codes WHERE (user_id, code_hash) NOT IN (SELECT user_id, code_hash FROM present_codes);
UPDATE api_tokens SET revoked_at = now() WHERE revoked_at IS NULL AND id NOT IN (SELECT id FROM present_tokens);
SQL
} | psql -Xq -v ON_ERROR_STOP=1 --single-transaction -U "$POSTGRES_USER" -d "$1" -f -
END
)
# Takes over from the replaced database who and what is disabled, the newer password, second factor and device key,
# the removed device passwords and the stricter settings. Groups, rights and policies stay as in the backup. $2 lists
# the IDs of the keys for secrets that the restored server has. A sealed value of another key cannot be taken over, so
# this account needs a new password, as does one that moved between a password here and a provider.
# Prints: accounts disabled, devices disabled, accounts with a newer credential, accounts that need a new password,
# administrators who could sign in before and after this.
CARRY_OVER=$(cat <<'END'
set -e
present() { psql -Xq -v ON_ERROR_STOP=1 -c "COPY ($1) TO STDOUT" -U "$POSTGRES_USER" -d "$POSTGRES_DB" || echo unreadable; }
{
    cat <<'SQL'
CREATE TEMP TABLE present_users (id uuid PRIMARY KEY, disabled_at timestamptz, absent_since timestamptz, password_hash text,
    provider_id uuid, subject text, totp_since timestamptz, totp_step bigint, email text);
CREATE TEMP TABLE present_factors (owner uuid PRIMARY KEY, key_id text, sealed bytea);
CREATE TEMP TABLE present_devices (id uuid PRIMARY KEY, disabled_at timestamptz, public_key bytea, enrolled_at timestamptz, verified_at timestamptz);
CREATE TEMP TABLE present_passwords (kind text, owner uuid, key_id text, sealed bytea, changed_at timestamptz, PRIMARY KEY (kind, owner));
CREATE TEMP TABLE present_settings (second_factor text, personal boolean, shared boolean);
COPY present_users FROM STDIN;
SQL
    present 'SELECT id, disabled_at, absent_since, password_hash, provider_id, subject, totp_since, totp_step, email FROM users'
    cat <<'SQL'
\.
COPY present_factors FROM STDIN;
SQL
    present "SELECT owner, key_id, sealed FROM sealed_secrets WHERE kind = 'totp'"
    cat <<'SQL'
\.
COPY present_devices FROM STDIN;
SQL
    present 'SELECT id, disabled_at, public_key, enrolled_at, verified_at FROM devices'
    cat <<'SQL'
\.
COPY present_passwords FROM STDIN;
SQL
    present "SELECT kind, owner, key_id, sealed, changed_at FROM sealed_secrets WHERE kind IN ('book', 'book_entry')"
    cat <<'SQL'
\.
COPY present_settings FROM STDIN;
SQL
    present 'SELECT second_factor, personal, shared FROM sign_in_settings CROSS JOIN saved_password_settings'
    cat <<'SQL'
\.
CREATE TEMP VIEW administrators AS
    SELECT count(*) AS n FROM users WHERE is_admin AND disabled_at IS NULL AND password_hash IS NOT NULL;
CREATE TEMP TABLE before AS SELECT n FROM administrators;

CREATE TEMP TABLE gone_users AS
    SELECT u.id FROM users u LEFT JOIN present_users p USING (id)
    WHERE u.disabled_at IS NULL AND (p.id IS NULL OR p.disabled_at IS NOT NULL);
CREATE TEMP TABLE gone_devices AS
    SELECT d.id FROM devices d LEFT JOIN present_devices p USING (id)
    WHERE d.disabled_at IS NULL AND (p.id IS NULL OR p.disabled_at IS NOT NULL);
UPDATE devices SET disabled_at = now() WHERE id IN (SELECT id FROM gone_devices);
UPDATE devices d SET public_key = p.public_key, enrolled_at = p.enrolled_at, verified_at = p.verified_at
    FROM present_devices p WHERE p.id = d.id AND p.public_key IS DISTINCT FROM d.public_key;
UPDATE users u SET absent_since = p.absent_since FROM present_users p WHERE p.id = u.id AND u.absent_since IS NULL;

CREATE TEMP TABLE changed AS
    SELECT id, password, app, email, moved OR password AND new_hash IS NULL OR app AND new_app AND NOT known_key AS reset FROM (
        SELECT u.id,
            (u.provider_id, u.subject) IS DISTINCT FROM (p.provider_id, p.subject) AS moved,
            u.password_hash IS DISTINCT FROM p.password_hash AS password,
            u.totp_since IS DISTINCT FROM p.totp_since AS app,
            u.email IS DISTINCT FROM p.email AS email,
            p.password_hash AS new_hash,
            p.totp_since IS NOT NULL AS new_app,
            coalesce(f.key_id = ANY (string_to_array(:'keys', ' ')), false) AS known_key
        FROM users u JOIN present_users p USING (id) LEFT JOIN present_factors f ON f.owner = u.id
    ) AS compared
    WHERE moved OR password OR app OR email;
-- The directory suspended these, and a reset account no longer belongs to a directory.
INSERT INTO gone_users SELECT id FROM changed JOIN present_users p USING (id) JOIN users u USING (id) WHERE reset AND p.absent_since IS NOT NULL AND u.disabled_at IS NULL EXCEPT SELECT id FROM gone_users;
UPDATE users SET disabled_at = now() WHERE id IN (SELECT id FROM gone_users);
UPDATE api_tokens SET revoked_at = now() WHERE revoked_at IS NULL AND user_id IN (SELECT id FROM changed WHERE reset);
UPDATE users SET password_hash = NULL, provider_id = NULL, subject = NULL, absent_since = NULL
    WHERE id IN (SELECT id FROM changed WHERE reset);
UPDATE users u SET password_hash = p.password_hash
    FROM present_users p JOIN changed c USING (id) WHERE u.id = p.id AND c.password AND NOT c.reset;
UPDATE users u SET totp_since = p.totp_since, totp_step = p.totp_step
    FROM present_users p JOIN changed c USING (id) WHERE u.id = p.id AND c.app AND NOT c.reset;
UPDATE users SET totp_since = NULL WHERE id IN (SELECT id FROM changed WHERE app AND reset);
DELETE FROM sealed_secrets WHERE kind IN ('totp', 'totp-new') AND owner IN (SELECT id FROM changed WHERE app);
INSERT INTO sealed_secrets (kind, owner, key_id, sealed)
    SELECT 'totp', f.owner, f.key_id, f.sealed FROM present_factors f
    JOIN changed c ON c.id = f.owner JOIN present_users p ON p.id = f.owner
    WHERE c.app AND NOT c.reset AND p.totp_since IS NOT NULL;
-- First none, because two accounts can have changed places.
UPDATE users SET email = NULL WHERE id IN (SELECT id FROM changed WHERE email);
UPDATE users u SET email = p.email FROM present_users p JOIN changed c USING (id) WHERE u.id = p.id AND c.email;

-- Device passwords in address books: one that was removed stays removed, and a newer one stays when it can be read.
DELETE FROM sealed_secrets s WHERE kind IN ('book', 'book_entry') AND NOT EXISTS (
    SELECT FROM present_passwords p WHERE p.kind = s.kind AND p.owner = s.owner
        AND (p.changed_at = s.changed_at OR p.key_id = ANY (string_to_array(:'keys', ' '))));
UPDATE sealed_secrets s SET key_id = p.key_id, sealed = p.sealed, changed_at = p.changed_at
    FROM present_passwords p WHERE p.kind = s.kind AND p.owner = s.owner AND p.changed_at <> s.changed_at;
-- Of these settings the stricter one stays.
UPDATE sign_in_settings s SET second_factor = p.second_factor FROM present_settings p
    WHERE array_position(ARRAY['nobody', 'administrators', 'everyone'], p.second_factor) > array_position(ARRAY['nobody', 'administrators', 'everyone'], s.second_factor);
UPDATE saved_password_settings s SET personal = s.personal AND p.personal, shared = s.shared AND p.shared FROM present_settings p;

CREATE TEMP TABLE concerned AS SELECT id FROM changed UNION SELECT id FROM gone_users;
DELETE FROM sessions WHERE user_id IN (SELECT id FROM concerned);
DELETE FROM sign_in_steps WHERE user_id IN (SELECT id FROM concerned);
DELETE FROM one_time_codes WHERE user_id IN (SELECT id FROM concerned);
DELETE FROM recovery_codes WHERE user_id IN (SELECT id FROM changed WHERE app OR reset);
SELECT (SELECT count(*) FROM gone_users), (SELECT count(*) FROM gone_devices), (SELECT count(*) FROM changed WHERE NOT reset),
    (SELECT count(*) FROM changed WHERE reset), (SELECT n FROM before), (SELECT n FROM administrators);
SQL
} | psql -XAtq -F ' ' -v ON_ERROR_STOP=1 -v keys="$2" --single-transaction -U "$POSTGRES_USER" -d "$1" -f -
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
        if [ -n "$used" ]; then
            in_database "$DROP" "$restored" </dev/null >&2 || true
            compose down >&2 || true
        else
            compose down --volumes >&2 || true
        fi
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
# Only a replaced database knows what was ended after the backup.
known=''
tables=$(in_database "$TABLES" </dev/null)
[ "$tables" = 0 ] || known=yes
[ -z "$known" ] || [ -n "$used" ] || fail 'the database already has tables. To replace what is there, add --replace'
in_database "$LOAD" "$restored" <"$backup/database.dump" >&2
in_database "$ROW_COUNTS" "$restored" </dev/null | cmp - "$backup/row-counts" >&2 || fail 'the database does not have the rows that the backup lists'
if [ -n "$known" ]; then
    carried=$(in_database "$CARRY_OVER" "$restored" "${keys[*]}" </dev/null) ||
        fail 'cannot take over from the replaced database which accounts and devices are disabled. Restore into an empty environment instead'
    read -r users devices newer reset admins_before admins_after <<<"$carried"
    if [ "$admins_before" != 0 ] && [ "$admins_after" = 0 ]; then
        fail 'no administrator could sign in after this restore, because all of them were disabled or need a new password. Enable one in the running server first, or restore into an empty environment'
    fi
    echo "Disabled after the backup and disabled again: $users accounts, $devices devices"
    echo "Accounts that keep their newer password or second factor: $newer"
    echo "Accounts that need a new password, because the newer one cannot be taken over: $reset"
fi
if [ -n "$keep_access" ]; then
    echo 'warning: sessions, API tokens and codes of the backup work again, also those that were ended or used after it' >&2
else
    in_database "$END_ACCESS" "$restored" "$known" </dev/null >&2
fi
in_database "$SWAP" "$restored" </dev/null >&2
state=swapped
[ -n "$known" ] || in_database "$DROP" proteodesk_replaced </dev/null >&2
[ -n "$known" ] || echo 'warning: nobody can tell which accounts and devices were disabled after the backup. They are active again when they were active then. Check them now' >&2
compose up --detach --wait --wait-timeout "$HEALTHY_WITHIN_SECONDS" >&2

echo "Restored: $installation, from the backup of $(of_backup created)"
[ -n "$keep_access" ] || echo 'All sessions have ended. API tokens and recovery codes work only if the replaced database still had them.'
[ -z "$used" ] || echo "The files from before are in $former. Delete them when you no longer need them."
[ -z "$known" ] || echo 'The database from before is proteodesk_replaced. Delete it when you no longer need it.'
