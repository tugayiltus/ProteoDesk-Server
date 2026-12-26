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
                  [--accept-providers] [--keep-access]

  --backup        folder that backup.sh made
  --installation  folder for the restored server, empty or not there yet
  --sealing-key   the key for secrets that belongs to this backup
  --replace       replace an installation that is in use. Its files and its database are kept under another name
  --accept-providers  with --replace: go on although a sign-in provider or directory of the backup was changed or
                  removed since then. Accounts of the backup can sign in through it again
  --keep-access   only for an empty environment: keep the sessions, API tokens and codes of the backup, also those that
                  were ended or used after it
END
    exit 2
}

backup='' installation='' key_file='' replace='' accept_providers='' keep_access=''
while [ $# -gt 0 ]; do
    case $1 in
    --replace) replace=yes ;;
    --accept-providers) accept_providers=yes ;;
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
[ -z "$replace" ] || [ -z "$keep_access" ] || fail '--keep-access is only for an empty environment'
need_root
umask 077

# The restored database only loses access compared with the backup and never gets a newer secret.
# Always, but for --keep-access:
END_ACCESS=$(cat <<'END'
psql -Xq -v ON_ERROR_STOP=1 --single-transaction -U "$POSTGRES_USER" -d "$1" -f - <<'SQL'
DELETE FROM sessions;
DELETE FROM sign_in_steps;
DELETE FROM sign_in_flows;
DELETE FROM one_time_codes;
DELETE FROM recovery_codes;
DELETE FROM device_challenges;
UPDATE api_tokens SET revoked_at = now() WHERE revoked_at IS NULL;
SQL
END
)
# With a replaced database: what is blocked, removed or different there does not work in the restored one either.
# Settings and policies that give nobody a right directly come from the backup as they were.
# Prints: accounts disabled, devices disabled, accounts reset, administrators who could sign in before and after. Then
# the names of the sign-in providers that differ, one on each line.
LOSE_ACCESS=$(cat <<'END'
set -e
# Copies columns of the replaced database into the table present_NAME. "r" is the row.
# A list that cannot be read ends in a line that is not valid, so nothing is changed.
present() { # table, columns
    echo "CREATE TEMP TABLE present_$1 AS SELECT $2 FROM $1 r WITH NO DATA;"
    echo "COPY present_$1 FROM STDIN;"
    psql -Xq -v ON_ERROR_STOP=1 -c "COPY (SELECT $2 FROM $1 r) TO STDOUT" -U "$POSTGRES_USER" -d "$POSTGRES_DB" || echo unreadable
    echo '\.'
}
only_present() { # table, columns: removes the rows that the replaced database does not have
    present "$1" "$2"
    echo "DELETE FROM $1 r WHERE NOT EXISTS (SELECT FROM present_$1 p WHERE ROW(p.*) IS NOT DISTINCT FROM ROW($2));"
}
{
    present users 'r.id, r.disabled_at, r.absent_since, r.is_admin, r.password_hash, r.provider_id, r.subject, r.totp_since, r.email'
    present devices 'r.id, r.disabled_at, r.public_key, r.owner_id, r.device_group_id'
    present address_books 'r.id, r.owner_id'
    present sealed_secrets 'r.kind, r.owner, r.changed_at'
    present user_groups 'r.id, r.members_visible'
    present control_roles 'r.id, r.forbidden'
    present saved_password_settings 'r.only_row, r.personal, r.shared'
    present identity_providers 'r.id, r.issuer, r.client_id, r.sign_up, r.checks_factor'
    present directories 'r.provider_id, r.url, r.search_account, r.base, r.people, r.login_attribute, r.id_attribute'
    only_present user_group_members 'r.user_group_id, r.user_id'
    only_present admin_rights 'r.user_id, r.user_group_id, r.name'
    only_present device_group_access 'r.device_group_id, r.user_group_id, r.control_role_id'
    only_present address_book_shares 'r.book_id, r.user_id, r.user_group_id, r.everyone, r.rule'
    only_present provider_groups 'r.provider_id, r.name, r.user_group_id'
    cat <<'SQL'
CREATE TEMP VIEW administrators AS
    SELECT count(*) AS n FROM users WHERE is_admin AND disabled_at IS NULL AND password_hash IS NOT NULL;
CREATE TEMP TABLE before AS SELECT n FROM administrators;

CREATE TEMP TABLE lost_users AS
    SELECT u.id FROM users u LEFT JOIN present_users p USING (id)
    WHERE u.disabled_at IS NULL AND (p.id IS NULL OR p.disabled_at IS NOT NULL OR p.absent_since IS NOT NULL);
CREATE TEMP TABLE reset_users AS
    SELECT u.id FROM users u JOIN present_users p USING (id)
    WHERE (u.password_hash, u.provider_id, u.subject, u.totp_since, u.email)
        IS DISTINCT FROM (p.password_hash, p.provider_id, p.subject, p.totp_since, p.email);
UPDATE users SET disabled_at = now() WHERE id IN (SELECT id FROM lost_users);
UPDATE users SET password_hash = NULL, provider_id = NULL, subject = NULL, absent_since = NULL, totp_since = NULL, email = NULL
    WHERE id IN (SELECT id FROM reset_users);
DELETE FROM sealed_secrets WHERE kind IN ('totp', 'totp-new') AND owner IN (SELECT id FROM reset_users);
UPDATE users u SET is_admin = false FROM present_users p WHERE p.id = u.id AND NOT p.is_admin;

CREATE TEMP TABLE lost_devices AS
    SELECT d.id FROM devices d LEFT JOIN present_devices p USING (id)
    WHERE d.disabled_at IS NULL AND (p.id IS NULL OR p.disabled_at IS NOT NULL
        OR (d.public_key, d.owner_id, d.device_group_id) IS DISTINCT FROM (p.public_key, p.owner_id, p.device_group_id));
UPDATE devices SET disabled_at = now() WHERE id IN (SELECT id FROM lost_devices);

DELETE FROM sealed_secrets s WHERE kind IN ('book', 'book_entry')
    AND NOT EXISTS (SELECT FROM present_sealed_secrets p WHERE (p.kind, p.owner, p.changed_at) = (s.kind, s.owner, s.changed_at));
-- A shared book follows its owner. It cannot be without one, so it goes when the new owner is not in the backup.
UPDATE address_books b SET owner_id = p.owner_id FROM present_address_books p
    WHERE p.id = b.id AND p.owner_id <> b.owner_id AND p.owner_id IN (SELECT id FROM users);
DELETE FROM address_books b USING present_address_books p WHERE p.id = b.id AND p.owner_id <> b.owner_id;
UPDATE user_groups g SET members_visible = false FROM present_user_groups p WHERE p.id = g.id AND NOT p.members_visible;
UPDATE control_roles r SET forbidden = ARRAY(SELECT unnest(r.forbidden) UNION SELECT unnest(p.forbidden))
    FROM present_control_roles p WHERE p.id = r.id;
UPDATE saved_password_settings s SET personal = s.personal AND p.personal, shared = s.shared AND p.shared
    FROM present_saved_password_settings p;
CREATE TEMP TABLE other_providers AS
    SELECT i.id, i.name FROM identity_providers i LEFT JOIN directories d ON d.provider_id = i.id
    LEFT JOIN present_identity_providers p ON p.id = i.id LEFT JOIN present_directories e ON e.provider_id = i.id
    WHERE p.id IS NULL OR (i.issuer, i.client_id, i.sign_up, i.checks_factor) IS DISTINCT FROM (p.issuer, p.client_id, p.sign_up, p.checks_factor)
        OR (d.url, d.search_account, d.base, d.people, d.login_attribute, d.id_attribute)
            IS DISTINCT FROM (e.url, e.search_account, e.base, e.people, e.login_attribute, e.id_attribute);
UPDATE identity_providers SET sign_up = false, checks_factor = false WHERE id IN (SELECT id FROM other_providers);
SELECT (SELECT count(*) FROM lost_users), (SELECT count(*) FROM lost_devices), (SELECT count(*) FROM reset_users),
    (SELECT n FROM before), (SELECT n FROM administrators);
SELECT name FROM other_providers ORDER BY name;
SQL
} | psql -XAtq -F ' ' -v ON_ERROR_STOP=1 --single-transaction -U "$POSTGRES_USER" -d "$1" -f -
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
# Only a replaced database knows who was blocked after the backup.
known=''
tables=$(in_database "$TABLES" </dev/null)
[ "$tables" = 0 ] || known=yes
[ -z "$known" ] || [ -n "$used" ] || fail 'the database already has tables. To replace what is there, add --replace'
in_database "$LOAD" "$restored" <"$backup/database.dump" >&2
in_database "$ROW_COUNTS" "$restored" </dev/null | cmp - "$backup/row-counts" >&2 || fail 'the database does not have the rows that the backup lists'
if [ -n "$known" ]; then
    lost=$(in_database "$LOSE_ACCESS" "$restored" </dev/null) ||
        fail 'cannot read from the replaced database who may still sign in. Restore into an empty environment instead'
    { read -r users devices reset admins_before admins_after && mapfile -t providers; } <<<"$lost"
    if [ "$admins_before" != 0 ] && [ "$admins_after" = 0 ]; then
        fail 'no administrator could sign in after this restore, because all of them are disabled, missing or have another password or second factor now. Restore into an empty environment instead'
    fi
    if [ ${#providers[@]} -gt 0 ]; then
        echo "Sign-in providers that were changed or removed after the backup: ${providers[*]@Q}" >&2
        # The database has no mark that stops the sign-in through a provider.
        [ -n "$accept_providers" ] || fail 'accounts could sign in through these providers of the backup again. Add --accept-providers to go on, then check them'
        echo 'Nobody new can sign up through them until an administrator allows it again. Check them now.' >&2
    fi
    echo "Disabled, because the replaced database does not let them in: $users accounts, $devices devices"
    echo "Accounts that need a new invitation, because their password, provider or second factor changed: $reset"
fi
if [ -n "$keep_access" ]; then
    echo 'warning: sessions, API tokens and codes of the backup work again, also those that were ended or used after it' >&2
else
    in_database "$END_ACCESS" "$restored" </dev/null >&2
fi
echo 'Settings and policies are those of the backup: connection rules, strategies, update policies, sign-in and mail settings. An administrator has to check them.'
in_database "$SWAP" "$restored" </dev/null >&2
state=swapped
[ -n "$known" ] || in_database "$DROP" proteodesk_replaced </dev/null >&2
[ -n "$known" ] || echo 'warning: nobody can tell which accounts and devices were disabled after the backup. They are active again when they were active then. Check them now' >&2
compose up --detach --wait --wait-timeout "$HEALTHY_WITHIN_SECONDS" >&2

echo "Restored: $installation, from the backup of $(of_backup created)"
[ -n "$keep_access" ] || echo 'All sessions, API tokens, recovery codes and one-time codes have ended. Create new ones.'
[ -z "$used" ] || echo "The files from before are in $former. Delete them when you no longer need them."
[ -z "$known" ] || echo 'The database from before is proteodesk_replaced. Delete it when you no longer need it.'
