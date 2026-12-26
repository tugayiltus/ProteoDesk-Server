#!/usr/bin/env bash
# Tests backup.sh and restore.sh with real containers: the management service, its database, hbbs and hbbr.
# It builds images, starts and removes containers and runs the scripts as root, so run it only on a test computer.
# A line "PASS broken: ..." shows that a check fails when the thing it looks at is broken.
set -euo pipefail
cd "$(dirname "$0")/../.."
files=$PWD/tests/recovery
work=$(mktemp -d)
site=$work/site
project=proteodesk-recovery-test
image=proteodesk-recovery-test
# The images of the original project. This test is about their files, not about their code.
servers=rustdesk/rustdesk-server@sha256:8ecdab65deb7c84652a626380e31d11a8f1fbafd97916d57f95c20628f943c00
service_user=10001
MIGRATION_SECONDS=20
# What a restore empties when it ends the access from before the backup.
ENDED='sessions|sign_in_steps|sign_in_flows|one_time_codes|recovery_codes|device_challenges'
export API_URL=http://127.0.0.1:21114 PROTEODESK_PUBLIC_ADDRESS=https://desk.example.test MAILBOX=$work

compose() { sudo docker compose --project-directory "$site" --file "$site/compose.yaml" --env-file "$site/.env" --env-file "$site/images.env" "$@"; }
of_project=label=com.docker.compose.project=$project
remove_project() {
    docker ps --all --quiet --filter "$of_project" | xargs --no-run-if-empty docker rm --force >/dev/null
    docker volume ls --quiet --filter "$of_project" | xargs --no-run-if-empty docker volume rm >/dev/null
    docker network ls --quiet --filter "$of_project" | xargs --no-run-if-empty docker network rm >/dev/null
}
finish() {
    code=$?
    trap - EXIT
    if [ "$code" != 0 ]; then
        echo '--- last command'
        tail -n 40 "$work/last" || true
        echo '--- services'
        compose logs --tail 30 || true
    fi
    remove_project || true
    sudo rm -rf "${work:?}"
    exit "$code"
}
trap finish EXIT

check() { # description, command...
    local what=$1
    shift
    if "$@"; then echo "PASS $what"; else echo "FAIL $what"; exit 1; fi
}
broken() { # description, command that must fail...
    local what=$1
    shift
    if "$@"; then echo "FAIL broken: $what"; exit 1; else echo "PASS broken: $what"; fi
}
is() { [ "$1" = "$2" ] || { echo "  expected: $2, found: $1"; return 1; }; }
sql() { compose exec -T database psql -XAtq -v ON_ERROR_STOP=1 -U desk -d desk -c "$1"; }
migration() { sql 'SELECT max(version) FROM _sqlx_migrations'; }
journey() { python3 "$files/journey.py" "$1" "$work" "${@:2}"; }

run_script() { # program, arguments...: keeps the output for the checks
    local code=0
    sudo "$@" 2>&1 | cat >"$work/last" || code=$?
    cat "$work/last" >>"$work/scripts.log"
    return "$code"
}
backup() { run_script "$PWD/deploy/backup.sh" --installation "$site" "$@"; }
restore() { run_script "$PWD/deploy/restore.sh" --installation "$site" "$@"; }
says() { grep -qF -- "$1" "$work/last" || { echo "  not said: $1"; return 1; }; }
refused() { # text of the message, command...
    local text=$1
    shift
    ! "$@" || { echo '  it was accepted'; return 1; }
    says "$text"
}

# Counted here again, without the code of the scripts. $1 is SQL that runs before and is not kept.
counts() {
    compose exec -T database psql -XAtq -F ' ' -v ON_ERROR_STOP=1 -U desk -d desk -f - <<SQL
BEGIN;
${1:-}
SELECT format('SELECT %L, count(*) FROM %I.%I', tablename, schemaname, tablename)
FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema') ORDER BY tablename COLLATE "C" \gexec
ROLLBACK;
SQL
}
same_counts() { counts "${1:-}" >"$work/counts.now" && diff "$work/counts.before" "$work/counts.now"; }
same_counts_but_access() {
    counts >"$work/counts.now" &&
        diff <(grep -vE "^($ENDED) " "$work/counts.before") <(grep -vE "^($ENDED) " "$work/counts.now")
}
every_table_counted() { [ "$(wc -l <"$work/counts.before")" -ge 30 ] && grep -q '^users 9$' "$work/counts.before"; }
same_server_key() {
    local public
    public=$(sudo cat "$site/data/id_ed25519.pub") && is "$public" "$server_key" &&
        compose logs --no-log-prefix hbbs | grep -qF "Key: $server_key"
}
registrations() {
    sudo python3 -c 'import sqlite3, sys
print(sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True).execute("SELECT id, hex(pk) FROM peer ORDER BY id").fetchall())' "$site/data/db_v2.sqlite3"
}
services() { compose ps --services --status running | sort | paste -sd ' ' -; }
all_running() { is "$(services)" 'database hbbr hbbs management'; }
nothing_there() {
    ! sudo test -e "$site" || { echo '  the folder is there'; return 1; }
    is "$(docker ps --all --quiet --filter "$of_project")$(docker volume ls --quiet --filter "$of_project")" ''
}
use_image() { sudo sed -i "s|^PROTEODESK_MANAGEMENT_IMAGE=.*|PROTEODESK_MANAGEMENT_IMAGE=$image:$1|" "$site/images.env"; }
service_starts() { compose up --detach --wait --wait-timeout 60 management >"$work/last" 2>&1; }
until_is() { # expected, command...
    local wanted=$1
    shift
    for _ in $(seq 60); do
        [ "$("$@" 2>/dev/null)" != "$wanted" ] || return 0
        sleep 1
    done
    is "$("$@")" "$wanted"
}

echo '--- build'
export CARGO_TARGET_DIR=$PWD/api/target
build() { # tag, folder of the service
    (cd "$2" && cargo build --locked --bin proteodesk-management)
    mkdir "$work/image-$1"
    cp "$CARGO_TARGET_DIR/debug/proteodesk-management" /etc/ssl/certs/ca-certificates.crt "$work/image-$1/"
    docker build --quiet --file "$files/Dockerfile" --tag "$image:$1" "$work/image-$1" >/dev/null
}
build current api
# A later version, whose second change takes long enough to be interrupted.
mkdir "$work/next"
tar --create --exclude=api/target api contracts | tar --extract -C "$work/next"
echo 'CREATE TABLE next_version (note text);' >"$work/next/api/migrations/9001_next.sql"
echo "SELECT pg_sleep($MIGRATION_SECONDS); ALTER TABLE next_version RENAME COLUMN note TO content;" >"$work/next/api/migrations/9002_next.sql"
build next "$work/next/api"

echo '--- prepare'
mkdir -p "$site/keys" "$site/data" "$work/other-key"
cp "$files/compose.yaml" "$site/"
(
    umask 077
    printf 'POSTGRES_PASSWORD=%s\nPROTEODESK_SERVICE_SECRET=%s\n' "$(openssl rand -hex 24)" "$(openssl rand -hex 32)" >"$site/.env"
    docker run --rm "$image:current" secrets-key >"$site/keys/secrets.key"
    docker run --rm "$image:current" secrets-key >"$work/other-key/secrets.key"
)
printf 'PROTEODESK_MANAGEMENT_IMAGE=%s\nPROTEODESK_HBBS_IMAGE=%s\nPROTEODESK_HBBR_IMAGE=%s\n' "$image:current" "$servers" "$servers" >"$site/images.env"
sudo chown -R "$service_user:$service_user" "$site/keys"
sudo chmod 700 "$site/keys"
compose up --detach --wait --wait-timeout 120 >"$work/last" 2>&1
compose exec -T management proteodesk-management setup-code | journey prepare
compose stop hbbs >/dev/null 2>&1
sudo python3 -c 'import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as peers:
    peers.execute("INSERT INTO peer (guid, id, uuid, pk, info) VALUES (?, ?, ?, ?, ?)", (b"1" * 16, "100000001", b"synthetic", b"2" * 32, "{}"))' "$site/data/db_v2.sqlite3"
compose start hbbs >/dev/null 2>&1
# Rows for each way to get access. Whoever is a member, has a right or a share here loses it after the backup, but for
# "leaver" and one saved device password, which show that a restore keeps what did not change.
id() { echo "00000000-0000-4000-8000-00000000000$1"; }
user() { echo "(SELECT id FROM users WHERE username = '$1')"; }
sql "UPDATE users SET is_admin = true WHERE username = 'demoted';
    INSERT INTO user_groups (id, name, members_visible) VALUES ('$(id 1)', 'Synthetic', true);
    INSERT INTO user_group_members (user_group_id, user_id) VALUES ('$(id 1)', $(user leaver)), ('$(id 1)', $(user factor));
    INSERT INTO admin_rights (user_id, user_group_id, name) VALUES ($(user leaver), '$(id 1)', 'view_members'), ($(user factor), '$(id 1)', 'view_members');
    INSERT INTO control_roles (id, name, forbidden) VALUES ('$(id 2)', 'Synthetic', '{audio}');
    INSERT INTO device_groups (id, name) VALUES ('$(id 3)', 'Kept'), ('$(id 4)', 'Closed');
    INSERT INTO device_group_access (device_group_id, user_group_id, control_role_id) VALUES ('$(id 3)', '$(id 1)', '$(id 2)'), ('$(id 4)', '$(id 1)', NULL);
    UPDATE devices SET device_group_id = '$(id 3)' WHERE rustdesk_id IN ('100000001', '100000005');
    INSERT INTO address_books (id, owner_id, name) VALUES ('$(id 5)', $(user factor), 'Synthetic');
    INSERT INTO address_book_shares (id, book_id, user_id, rule) VALUES ('$(id 6)', '$(id 5)', $(user leaver), 1), ('$(id 7)', '$(id 5)', $(user newpass), 3);
    INSERT INTO identity_providers (id, name, issuer, client_id, sign_up, checks_factor)
        VALUES ('$(id 8)', 'Changed', 'https://provider.example.test', 'synthetic', true, true), ('$(id 9)', 'Changed directory', NULL, NULL, true, false),
            ('$(id d)', 'Kept', 'https://kept.example.test', 'synthetic', true, true), ('$(id e)', 'Removed', 'https://removed.example.test', 'synthetic', true, true);
    INSERT INTO directories (provider_id, url, search_account, base, people, login_attribute, id_attribute)
        VALUES ('$(id 9)', 'ldaps://directory.example.test', 'cn=search', 'dc=example', '(uid=*)', 'uid', 'entryUUID');
    INSERT INTO provider_groups (provider_id, name, user_group_id) VALUES ('$(id 8)', 'kept', '$(id 1)'), ('$(id 8)', 'removed', '$(id 1)');
    INSERT INTO sealed_secrets (kind, owner, key_id, sealed) SELECT 'book_entry', owner, key_id, sealed
        FROM (SELECT key_id, sealed FROM sealed_secrets WHERE kind = 'totp') s, unnest(ARRAY['$(id a)', '$(id b)', '$(id c)']::uuid[]) owner;
    UPDATE saved_password_settings SET shared = true;
    INSERT INTO strategies (id, name, revision) VALUES ('$(id f)', 'Of the backup', 1);"
server_key=$(sudo cat "$site/data/id_ed25519.pub")
peers=$(registrations)
first=$(migration)
check 'a session works before the backup' journey session
check 'a device proof works before the backup' journey proof
check 'the server has its public key before the backup' same_server_key
counts >"$work/counts.before"
check 'the rows of every table are counted' every_table_counted

echo '--- backup'
backups=$work/backups
vault=$work/vault
no_backup() { [ -z "$(sudo ls -A "$backups" 2>/dev/null)$(sudo ls -A "$vault" 2>/dev/null)" ] || { echo '  something is left'; return 1; }; }
check 'a backup without a place for the sealing key is refused' refused '--sealing-key-to' backup --to "$backups"
check 'the sealing key may not lie in the folder of the backup' refused 'must not be in the folder of the backup' backup --to "$backups" --sealing-key-to "$backups/keys"
sudo cp "$site/keys/secrets.key" "$site/data/copy.key"
check 'a second copy of the sealing key is found' refused 'also holds the key for secrets' backup --to "$backups" --sealing-key-to "$vault"
check 'a failed backup leaves nothing' no_backup
check 'after a failed backup the services run' all_running
sudo rm "$site/data/copy.key"
sudo mv "$site/keys/secrets.key" "$work/moved.key"
check 'an installation that lost its sealing key is not saved' refused 'does not have this key' backup --to "$backups"
sudo mv "$work/moved.key" "$site/keys/secrets.key"
check 'a backup is made' backup --to "$backups" --sealing-key-to "$vault"
check 'after the backup the services run' all_running
saved=$backups/$(sudo ls "$backups")
key=$vault/$(sudo ls "$vault")
private_files() { is "$(sudo find "$backups" "$vault" \( ! -user root -o -perm /077 \) -print)" ''; }
check 'only root can read the backup and the key' private_files
key_is_in() { sudo grep -rqaFf "$key" "$1"; }
key_is_apart() { key_is_in "$vault" && ! key_is_in "$saved"; }
check 'the sealing key is in its own folder and not in the backup' key_is_apart
databases() { sql "SELECT string_agg(datname, ' ' ORDER BY datname) FROM pg_database WHERE NOT datistemplate"; }
check 'no database of the backup is left' is "$(databases)" 'desk postgres'

echo '--- empty environment'
compose down --volumes >/dev/null 2>&1
sudo mv "$site" "$work/lost"
check 'the environment is empty' nothing_there
bad_copy() { sudo rm -rf "${work:?}/bad" && sudo cp -a "$saved" "$work/bad"; }
renew_sums() { sudo sh -c "cd '$work/bad' && sha256sum database.dump files.tar manifest row-counts >SHA256SUMS"; }
for name in database.dump files.tar manifest row-counts SHA256SUMS; do
    bad_copy
    sudo rm "$work/bad/$name"
    check "a backup without $name is refused" refused "not complete: $name is missing" restore --backup "$work/bad" --sealing-key "$key"
done
for name in database.dump files.tar manifest row-counts; do
    bad_copy
    echo changed | sudo tee -a "$work/bad/$name" >/dev/null
    check "a changed $name is refused" refused 'a checksum is wrong' restore --backup "$work/bad" --sealing-key "$key"
done
check 'a backup without its sealing key is refused' refused 'needs its key for secrets' restore --backup "$saved"
check 'a missing file of the sealing key is refused' refused 'the key for secrets is missing' restore --backup "$saved" --sealing-key "$work/none.key"
check 'another sealing key is refused' refused 'does not belong to this backup' restore --backup "$saved" --sealing-key "$work/other-key/secrets.key"
check 'nothing was written by the refused restores' nothing_there
bad_copy
sudo sed -i 's/^public.users .*/public.users 99/' "$work/bad/row-counts"
renew_sums
check 'a backup with other rows than it lists is refused' refused 'does not have the rows' restore --backup "$work/bad" --sealing-key "$key"
check 'a restore that failed late leaves nothing' nothing_there

active_tokens() { sql 'SELECT count(*) FROM api_tokens WHERE revoked_at IS NULL'; }
access_ended() { is "$(active_tokens) $(sql 'SELECT (SELECT count(*) FROM recovery_codes) + (SELECT count(*) FROM sessions)')" '0 0' && ! journey token; }
UNKNOWN='nobody can tell which accounts and devices were disabled'
KEPT='warning: sessions, API tokens and codes of the backup work again'
sealing_key_is_private() { is "$(sudo stat -c '%u:%g %a' "$site/keys/secrets.key")" "$service_user:$service_user 600"; }
works() { # name of the state
    check "a login works $1" journey login
    check "a device proof works $1" journey proof
    check "a sealed secret works $1" journey secret
}
check 'a restore into an empty environment works' restore --backup "$saved" --sealing-key "$key"
# Fails when a migration adds a table or a column that columns.txt does not have.
known_columns() {
    sql "SELECT table_name || '.' || column_name FROM information_schema.columns JOIN information_schema.tables USING (table_schema, table_name)
        WHERE table_schema = 'public' AND table_type = 'BASE TABLE'" | LC_ALL=C sort >"$work/columns.now"
    grep -v '^#' "$files/columns.txt" | awk '{ sub(":", "", $1); for (i = 2; i <= NF; i++) if ($i != "+*") print $1 "." (sub(/^[+=]/, "", $i) ? $i : "unmarked " $i) }' | LC_ALL=C sort |
        diff - "$work/columns.now"
}
# Every column with "+" is in a part of restore.sh about its table.
access_is_treated() {
    local table names name
    while IFS=': ' read -r table names; do
        while IFS= read -r name; do
            if [ "$name" = '*' ]; then
                grep -qx "DELETE FROM $table;" "$1"
            else
                grep -qE "(present|UPDATE) $table .*\b$name\b" "$1"
            fi || { echo "  not treated: $table $name"; return 1; }
        done < <(tr ' ' '\n' <<<"$names" | sed -n 's/^+//p')
    done < <(grep -v '^#' "$files/columns.txt")
}
check 'every table and column is known' known_columns
sql 'ALTER TABLE devices ADD COLUMN blocked_at timestamptz'
broken 'a new column is known' known_columns
sql 'ALTER TABLE devices DROP COLUMN blocked_at; CREATE TABLE new_rights (user_id uuid)'
broken 'a new table is known' known_columns
sql 'DROP TABLE new_rights'
check 'the restore treats every column that gives or takes access' access_is_treated deploy/restore.sh
grep -v 'present directories' deploy/restore.sh >"$work/untreated"
broken 'the restore treats every column that gives or takes access' access_is_treated "$work/untreated"
check 'equal rows of every table, but for the access that ended' same_counts_but_access
check 'sessions, API tokens and recovery codes of the backup have ended' access_ended
check 'the restore warns that nobody knows what was disabled later' says "$UNKNOWN"
check 'the public key of the server is the same' same_server_key
check 'hbbs has its registrations' is "$(registrations)" "$peers"
check 'the sealing key has its owner and is private' sealing_key_is_private
works 'in the empty environment'

sql "UPDATE users SET password_hash = (SELECT password_hash FROM users WHERE username = 'leaver') WHERE username = 'root'"
broken 'a login with another password in the database' journey login
sql "UPDATE devices SET public_key = sha256(public_key) WHERE rustdesk_id = '100000001'"
broken 'a device proof with another key in the database' journey proof
sql "UPDATE sealed_secrets SET sealed = set_byte(sealed, 20, get_byte(sealed, 20) # 1)"
broken 'a changed sealed secret' journey secret
sudo mv "$site/data/id_ed25519" "$site/data/id_ed25519.pub" "$work/"
compose up --detach --force-recreate hbbs >/dev/null 2>&1
until_is yes sudo sh -c "test -s '$site/data/id_ed25519.pub' && echo yes"
broken 'a server with a new key pair' same_server_key
sudo cp "$work/other-key/secrets.key" "$site/keys/secrets.key"
sudo chown "$service_user" "$site/keys/secrets.key"
compose rm --force --stop management >/dev/null 2>&1
broken 'the service starts with another sealing key' service_starts
compose logs --no-log-prefix management >"$work/last" 2>&1
check 'the service names the sealing key as the reason' says PROTEODESK_SECRETS_KEY_FILE

compose down --volumes >/dev/null 2>&1
sudo rm -rf "${site:?}"
check 'a restore that keeps the access works' restore --backup "$saved" --sealing-key "$key" --keep-access
check 'equal rows of every table' same_counts
broken 'one lost row is noticed' same_counts "DELETE FROM recovery_codes WHERE ctid = (SELECT ctid FROM recovery_codes LIMIT 1);"
check 'keeping the access gives a warning' says "$KEPT"
broken 'the access has ended although it was kept' access_ended
check 'a session of the backup works when it was kept' journey session
check 'an API token of the backup works when it was kept' journey token
sql 'DELETE FROM sessions'
broken 'a session that is not in the database' journey session

echo '--- an installation in use'
marker() { sql "SELECT count(*) FROM pg_tables WHERE tablename = 'from_before'"; }
sql 'CREATE TABLE from_before ()'
sudo touch "$site/data/from-before"
check 'keeping the access is refused when an installation is replaced' refused 'only for an empty environment' restore --backup "$saved" --sealing-key "$key" --replace --keep-access
database_container=$(compose ps --quiet database)
check 'an installation in use is not replaced without --replace' refused 'add --replace' restore --backup "$saved" --sealing-key "$key"
untouched() { is "$(compose ps --quiet database)" "$database_container" && is "$(marker)" 1 && all_running; }
check 'the refused restore did not touch it' untouched
check 'a replacement that fails late is refused' refused 'does not have the rows' restore --backup "$work/bad" --sealing-key "$key" --replace
went_back() {
    until_is 1 marker && sudo test -e "$site/data/from-before" && all_running &&
        is "$(databases)" 'desk postgres' && is "$(sudo find "$work" -maxdepth 1 -name 'site.replaced-*')" ''
}
check 'it goes back to the files and the database from before' went_back
until_is 200 curl --silent --output /dev/null --write-out '%{http_code}' "$API_URL/admin/v1/health"

change_after_backup() {
    sql "UPDATE users SET disabled_at = now() WHERE username = 'leaver';
        DELETE FROM users WHERE username = 'deleted';
        UPDATE users SET password_hash = $(user leaver | sed 's/SELECT id/SELECT password_hash/') WHERE username = 'newpass';
        UPDATE users SET password_hash = NULL, provider_id = '$(id 8)', subject = 'moved' WHERE username = 'moved';
        UPDATE users SET password_hash = NULL, provider_id = '$(id 8)', subject = 'suspended', absent_since = now() WHERE username = 'suspended';
        UPDATE users SET is_admin = false WHERE username = 'demoted';
        UPDATE devices SET disabled_at = now() WHERE rustdesk_id = '100000002';
        DELETE FROM devices WHERE rustdesk_id = '100000003';
        UPDATE devices SET public_key = 'newer' WHERE rustdesk_id = '100000004';
        UPDATE devices SET device_group_id = '$(id 4)' WHERE rustdesk_id = '100000005';
        DELETE FROM sealed_secrets WHERE owner = '$(id a)';
        UPDATE sealed_secrets SET sealed = 'newer', changed_at = clock_timestamp() WHERE owner = '$(id b)';
        DELETE FROM user_group_members WHERE user_id = $(user factor);
        DELETE FROM admin_rights WHERE user_id = $(user factor);
        DELETE FROM device_group_access WHERE device_group_id = '$(id 4)';
        UPDATE address_book_shares SET rule = 1 WHERE id = '$(id 7)';
        UPDATE address_books SET owner_id = $(user newpass) WHERE id = '$(id 5)';
        DELETE FROM provider_groups WHERE name = 'removed';
        UPDATE control_roles SET forbidden = '{file}' WHERE id = '$(id 2)';
        UPDATE user_groups SET members_visible = false;
        UPDATE saved_password_settings SET shared = false;
        UPDATE strategies SET name = 'Newer' WHERE id = '$(id f)';
        UPDATE identity_providers SET client_id = 'changed' WHERE id = '$(id 8)';
        UPDATE directories SET people = '(memberOf=cn=staff)';
        DELETE FROM identity_providers WHERE id = '$(id e)';"
    journey enroll newapp
}
holds() { is "$(sql "$1")" "$2"; }
account_is_disabled() { holds "SELECT disabled_at IS NOT NULL FROM users WHERE username = '$1'" t && ! journey login "$1" "$2"; }
device_is_disabled() { holds "SELECT disabled_at IS NOT NULL FROM devices WHERE rustdesk_id = '$1'" t; }
account_is_reset() {
    holds "SELECT num_nonnulls(password_hash, provider_id, subject, totp_since, email) + (SELECT count(*) FROM sealed_secrets WHERE kind = 'totp' AND owner = u.id)
        FROM users u WHERE username = '$1'" 0 && ! journey login "$1" 2
}
nothing_newer() {
    holds "SELECT (SELECT count(*) FROM users WHERE username = 'newpass' AND password_hash = $(user leaver | sed 's/SELECT id/SELECT password_hash/'))
        + (SELECT count(*) FROM users WHERE provider_id IS NOT NULL) + (SELECT count(*) FROM devices WHERE public_key = 'newer')
        + (SELECT count(*) FROM sealed_secrets WHERE sealed = 'newer')" 0
}
numbers_printed() { says 'let them in: 3 accounts, 4 devices' && says 'factor changed: 4'; }
access_is_lost() { # check or broken
    "$1" 'an account that was disabled after the backup is disabled' account_is_disabled leaver 3
    "$1" 'an account that is missing in the replaced database is disabled' account_is_disabled deleted 2
    "$1" 'an account that the directory suspended after the backup is disabled' account_is_disabled suspended 4
    "$1" 'an account with a newer password is reset' account_is_reset newpass
    "$1" 'an account that moved to a provider is reset' account_is_reset moved
    "$1" 'an account with a newer second factor is reset' account_is_reset newapp
    "$1" 'a former administrator is none' holds "SELECT is_admin FROM users WHERE username = 'demoted'" f
    "$1" 'a device that was disabled after the backup is disabled' device_is_disabled 100000002
    "$1" 'a device that is missing in the replaced database is disabled' device_is_disabled 100000003
    "$1" 'a device with a newer key is disabled' device_is_disabled 100000004
    "$1" 'a device that left its group is disabled' device_is_disabled 100000005
    "$1" 'only a saved device password that did not change is left' holds "SELECT string_agg(owner::text, ' ') FROM sealed_secrets WHERE kind = 'book_entry'" "$(id c)"
    "$1" 'only a member that stayed is in the group' holds "SELECT string_agg(username, ' ') FROM user_group_members JOIN users ON id = user_id" leaver
    "$1" 'only an administrator right that stayed is left' holds "SELECT string_agg(username, ' ') FROM admin_rights JOIN users ON id = user_id" leaver
    "$1" 'only access to a device group that stayed is left' holds "SELECT string_agg(device_group_id::text, ' ') FROM device_group_access" "$(id 3)"
    "$1" 'only a share that did not change is left' holds "SELECT string_agg(id::text, ' ') FROM address_book_shares" "$(id 6)"
    "$1" 'a shared book has its present owner' holds "SELECT username FROM address_books b JOIN users u ON u.id = b.owner_id WHERE b.id = '$(id 5)'" newpass
    "$1" 'only a group of a provider that stayed is left' holds "SELECT string_agg(name, ' ') FROM provider_groups" kept
    "$1" 'members do not see each other any more' holds 'SELECT members_visible FROM user_groups' f
    "$1" 'a control role forbids what either database forbids' holds "SELECT forbidden @> '{audio,file}' FROM control_roles WHERE id = '$(id 2)'" t
    "$1" 'saved passwords are shared only where both databases allow it' holds 'SELECT shared FROM saved_password_settings' f
    "$1" 'nobody new signs up through a provider that changed' holds "SELECT string_agg(name, ' ') FROM identity_providers WHERE sign_up" Kept
    "$1" 'the numbers of these accounts and devices are printed' numbers_printed
    "$1" 'all sessions, API tokens and codes have ended' access_ended
}
# Copies of the scripts without one step, to show that the checks notice it.
without() { # name, with the sed script on the input
    mkdir "$work/$1"
    cp deploy/recovery.sh "$work/$1/"
    sed -f - deploy/restore.sh >"$work/$1/restore.sh"
    chmod +x "$work/$1/restore.sh"
    ! cmp -s deploy/restore.sh "$work/$1/restore.sh" || { echo "FAIL the step is not in restore.sh: $1"; exit 1; }
}
replace_without() { # name, more options
    check "a restore without the step: $1" run_script "$work/$1/restore.sh" --installation "$site" --backup "$saved" --sealing-key "$key" --replace "${@:2}"
}
without losing-access <<'END'
s/^if \[ -n "\$known" \]; then$/if false; then/
s/^    in_database "\$END_ACCESS".*/    :/
END
without last-administrator <<'END'
s/^        fail 'no administrator could sign in.*/        :/
END

change_after_backup
replace_without losing-access
access_is_lost broken
broken 'the warning of an empty environment, when a database was replaced' says "$UNKNOWN"
change_after_backup
check 'a replacement that opens a changed provider again is refused' refused 'Add --accept-providers' restore --backup "$saved" --sealing-key "$key" --replace
check 'it names the providers' says "'Changed' 'Changed directory' 'Removed'"
check 'the installation has its providers from before' until_is 0 sql "SELECT count(*) FROM identity_providers WHERE name = 'Removed'"
check 'an installation in use is replaced with --replace' restore --backup "$saved" --sealing-key "$key" --replace --accept-providers
access_is_lost check
check 'a device that left its group keeps the group of the backup' holds "SELECT device_group_id FROM devices WHERE rustdesk_id = '100000005'" "$(id 3)"
settings_of_backup() { holds "SELECT name FROM strategies WHERE id = '$(id f)'" 'Of the backup'; }
check 'settings and policies are those of the backup' settings_of_backup
check 'the restore tells to check them' says 'An administrator has to check them'
sql "UPDATE strategies SET name = 'Newer' WHERE id = '$(id f)'"
broken 'settings and policies are those of the backup' settings_of_backup
check 'no newer secret came into the restored database' nothing_newer
sql "UPDATE devices SET public_key = 'newer' WHERE rustdesk_id = '100000004'"
broken 'a newer secret in the restored database' nothing_newer
check 'the public key of the server is the same after the replacement' same_server_key
works 'after the replacement'
former_is_kept() {
    is "$(databases)" 'desk postgres proteodesk_replaced' && [ -n "$(sudo find "$work" -maxdepth 1 -name 'site.replaced-*')" ]
}
check 'the files and the database from before are kept' former_is_kept

administrators() { sql 'SELECT count(*) FROM users WHERE is_admin AND disabled_at IS NULL AND password_hash IS NOT NULL'; }
sql "UPDATE users SET disabled_at = now() WHERE username = 'root'"
sql 'CREATE TABLE from_before ()'
check 'a restore that locks out the last administrator is refused' refused 'no administrator could sign in' restore --backup "$saved" --sealing-key "$key" --replace
check 'the running installation stays as it was' until_is 1 marker
disabled_administrator() { is "$(administrators)" 0; }
check 'its administrator is still disabled' disabled_administrator
replace_without last-administrator --accept-providers
administrator_left() { is "$(administrators)" 1; }
broken 'an administrator can sign in' administrator_left
sql "UPDATE users SET disabled_at = NULL WHERE username = 'root'"
check 'an administrator can sign in again' administrator_left

echo '--- an interrupted migration'
use_image next
compose up --detach management >/dev/null 2>&1
until_is 9001 migration
compose kill management >/dev/null 2>&1
half_done() { is "$(migration) $(sql "SELECT column_name FROM information_schema.columns WHERE table_name = 'next_version'")" '9001 note'; }
check 'the migration was interrupted in the middle' half_done
use_image current
broken 'the previous version starts with the changed database' service_starts
compose logs --no-log-prefix management >"$work/last" 2>&1
check 'the previous version names the unknown migration as the reason' says 'missing in the resolved migrations'
is_first_version() {
    is "$(migration)" "$first" && is "$(sql "SELECT count(*) FROM pg_tables WHERE tablename = 'next_version'")" 0 &&
        sudo grep -qxF "PROTEODESK_MANAGEMENT_IMAGE=$image:current" "$site/images.env"
}
broken 'the database has the version of the backup' is_first_version
# A database that cannot be read must not let anybody in.
sql 'ALTER TABLE admin_rights RENAME TO unreadable'
check 'a replaced database that cannot be read stops the restore' refused 'cannot read from the replaced database' restore --backup "$saved" --sealing-key "$key" --replace
sql 'ALTER TABLE unreadable RENAME TO admin_rights'
check 'the backup recovers the interrupted migration' restore --backup "$saved" --sealing-key "$key" --replace --accept-providers
check 'the database has the version of the backup' is_first_version
works 'after the interrupted migration'

echo '--- back to the previous version'
use_image next
check 'the next version starts' service_starts
check 'the next version changed the database' is "$(migration)" 9002
broken 'the previous version runs' is_first_version
check 'the backup brings the previous version back' restore --backup "$saved" --sealing-key "$key" --replace --accept-providers
check 'the previous version runs' is_first_version
check 'the public key of the server is the same with the previous version' same_server_key
check 'hbbs has its registrations with the previous version' is "$(registrations)" "$peers"
works 'with the previous version'

echo '--- output'
sudo sh -c "cut -d= -f2 '$work/lost/.env'; cat '$key' '$work/lost/data/id_ed25519'; echo" | grep . >"$work/secrets"
check 'the four secrets are known' is "$(grep -c . "$work/secrets")" 4
says_no_secret() { ! grep -qFf "$work/secrets" "$1"; }
check 'the scripts print no secret' says_no_secret "$work/scripts.log"
sudo cat "$site/.env" | cat - "$work/scripts.log" >"$work/with-secret"
broken 'an output with a secret' says_no_secret "$work/with-secret"
echo 'ALL PASSED'
