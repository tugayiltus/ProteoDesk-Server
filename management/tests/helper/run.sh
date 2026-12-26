#!/usr/bin/env bash
# Tests the helper that updates the server with real containers, a real database and signed releases.
# It starts and removes containers and runs the helper as root, so run it only on a test computer.
set -euo pipefail
cd "$(dirname "$0")/../../api"
files=../tests/helper
registry=127.0.0.1:5000
image=$registry/proteodesk-management
work=$(mktemp -d)
folder=$work/installation
socket=$work/helper.sock
helper=target/debug/proteodesk-helper

compose() { docker compose --project-directory "$folder" --env-file "$folder/images.env" "$@"; }
finish() {
    code=$?
    sudo pkill -f "^$PWD/$helper$" || true
    if [ "$code" != 0 ]; then
        cat "$work/helper.log" || true
        compose logs --tail 50 || true
    fi
    compose down --volumes --timeout 1 >/dev/null 2>&1 || true
    docker rm --force proteodesk-test-registry >/dev/null 2>&1 || true
    sudo rm -rf "$work"
    exit "$code"
}
trap finish EXIT

check() { # description, command...
    local what=$1
    shift
    if "$@"; then echo "PASS $what"; else echo "FAIL $what"; exit 1; fi
}
sql() { compose exec -T database psql -XAtq -U desk -d desk -c "$1"; }
ask() { PROTEODESK_HELPER_SOCKET=$socket $helper "$@"; }
start_helper() {
    sudo env PROTEODESK_HELPER_SOCKET="$socket" PROTEODESK_INSTALLATION="$folder" PROTEODESK_HELPER_FOLDER="$work/helper" \
        PROTEODESK_UPDATE_ROOT_FILE="$work/root.json" PROTEODESK_HELPER_CALLER="$(id -u)" "$PWD/$helper" >>"$work/helper.log" 2>&1 &
    for _ in $(seq 240); do
        if ask status >"$work/status" 2>/dev/null; then return; fi
        sleep 1
    done
    echo "FAIL the helper does not start"
    exit 1
}
take() { sudo rm -rf "$work/helper/updates/incoming"; sudo cp -a "$work/$1/incoming" "$work/helper/updates/incoming"; }
outcome() { # waits for the end of the last update
    for _ in $(seq 240); do
        ask status >"$work/status"
        if [ "$(jq -r .status.run.outcome "$work/status")" != null ]; then break; fi
        sleep 1
    done
    jq -r .status.run.outcome "$work/status"
}
is() { [ "$1" = "$2" ] || { echo "  expected: $2, found: $1"; return 1; }; }
running() { docker inspect --format '{{.Config.Image}}' "$(compose ps -q "$1")"; }
migration() { sql 'SELECT max(version) FROM _sqlx_migrations'; }

cargo build --locked --bin proteodesk-helper --example test_release
docker run -d --name proteodesk-test-registry -p "$registry:5000" \
    registry:2@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373 >/dev/null
publish() { # tag, migration, healthy
    docker build -q --build-arg MIGRATION="$2" --build-arg HEALTHY="$3" -t "$image:$1" "$files" >/dev/null
    docker push -q "$image:$1" >/dev/null
    docker inspect --format '{{index .RepoDigests 0}}' "$image:$1" | cut -d@ -f2
}
old=$(publish old 1 yes)
bad=$(publish bad 2 no)
good=$(publish good 2 yes)
docker tag "$image:old" "$registry/proteodesk-hbbs:old"
docker push -q "$registry/proteodesk-hbbs:old" >/dev/null
# The helper has to fetch the images itself.
docker rmi "$image:bad" "$image:good" >/dev/null
target/debug/examples/test_release "$work" "$image" "bad=$bad" "good=$good"

mkdir "$folder" "$work/helper"
cp "$files/compose.yaml" "$folder/"
cat >"$folder/start.sql" <<'SQL'
CREATE TABLE _sqlx_migrations (version bigint, success boolean);
INSERT INTO _sqlx_migrations VALUES (1, true);
CREATE TABLE notes (text text);
CREATE TABLE sessions (name text);
CREATE TABLE sign_in_steps (name text);
CREATE TABLE sign_in_flows (name text);
CREATE TABLE one_time_codes (name text);
CREATE TABLE recovery_codes (user_id uuid, code_hash bytea);
CREATE TABLE api_tokens (id uuid PRIMARY KEY, name text, revoked_at timestamptz);
SQL
cat >"$folder/images.env" <<SETTINGS
PROTEODESK_HBBS_IMAGE=$registry/proteodesk-hbbs@$old
PROTEODESK_MANAGEMENT_IMAGE=$image@$old
PROTEODESK_VERSION=1.5.4
SETTINGS
cp "$folder/images.env" "$work/before.env"
compose up --detach --wait
sql "INSERT INTO notes VALUES ('before')"
for table in sessions sign_in_steps sign_in_flows one_time_codes; do sql "INSERT INTO $table VALUES ('ended later')"; done
sql "INSERT INTO recovery_codes VALUES (gen_random_uuid(), 'kept'), (gen_random_uuid(), 'also kept'), (gen_random_uuid(), 'used later')"
# Together they are longer than one argument of a command can be.
sql "INSERT INTO recovery_codes SELECT gen_random_uuid(), sha256(n::text::bytea) FROM generate_series(1, 5000) n"
sql "INSERT INTO api_tokens VALUES (gen_random_uuid(), 'kept'), (gen_random_uuid(), 'also kept'), (gen_random_uuid(), 'revoked later')"
hbbs=$(compose ps -q hbbs)

open_folder_is_refused() {
    chmod 755 "$work/helper"
    ! sudo env PROTEODESK_HELPER_SOCKET="$socket" PROTEODESK_INSTALLATION="$folder" PROTEODESK_HELPER_FOLDER="$work/helper" \
        PROTEODESK_UPDATE_ROOT_FILE="$work/root.json" PROTEODESK_HELPER_CALLER="$(id -u)" timeout 20 "$PWD/$helper" 2>"$work/refused" &&
        grep -q 'other users can open' "$work/refused"
}
check 'start: a folder that is open for others is refused' open_folder_is_refused
chmod 700 "$work/helper"
sudo chown -R root "$work/helper"
start_helper
check 'start: the installed version' is "$(jq -r .status.version "$work/status")" 1.5.4
chmod 755 "$work"
other_user_is_refused() {
    cp "$helper" "$work/asks"
    ! sudo -u nobody env PROTEODESK_HELPER_SOCKET="$socket" "$work/asks" status 2>/dev/null &&
        # Also when the rights of the file are wrong.
        sudo chmod 666 "$socket" &&
        ! sudo -u nobody env PROTEODESK_HELPER_SOCKET="$socket" "$work/asks" status 2>/dev/null &&
        ask status >/dev/null && sudo chmod 600 "$socket"
}
check 'socket: another user is refused' other_user_is_refused

take bad
ask apply 1.5.5 >/dev/null
check 'unhealthy release: the old version comes back' is "$(outcome)" recovered
check 'unhealthy release: the old image runs' is "$(running management)" "$image@$old"
check 'unhealthy release: the change of the database is undone' is "$(migration)" 1
check 'unhealthy release: the data is there' is "$(sql 'SELECT text FROM notes')" before
check 'unhealthy release: the settings are the old ones' cmp "$folder/images.env" "$work/before.env"

take good
ask apply 1.5.5 >/dev/null
check 'good release: installed' is "$(outcome)" installed
check 'good release: the new image runs' is "$(running management)" "$image@$good"
check 'good release: the database has the change' is "$(migration)" 2
check 'good release: the data is there' is "$(sql 'SELECT content FROM notes')" before
check 'good release: the other part was not touched' is "$(compose ps -q hbbs)" "$hbbs"

sql "UPDATE api_tokens SET revoked_at = now() WHERE name = 'revoked later'"
sql "DELETE FROM recovery_codes WHERE code_hash = 'used later'"
update=$(jq -r .status.run.id "$work/status")
history=$work/helper/history.json
sudo jq '.[-1].started_at = "2026-01-01T00:00:00Z"' "$history" >"$work/history"
sudo tee "$history" <"$work/history" >/dev/null
only_root_goes_back_late() {
    ! ask recover "$update" 2>/dev/null && ! ask recover "$update" --accept-old-backup 2>/dev/null &&
        sudo env PROTEODESK_HELPER_SOCKET="$socket" "$helper" recover "$update" --accept-old-backup >/dev/null
}
check 'going back: after a day only root can' only_root_goes_back_late
check 'going back: done' is "$(outcome)" recovered
check 'going back: the old image runs' is "$(running management)" "$image@$old"
check 'going back: the change of the database is undone' is "$(migration)" 1
check 'going back: the data is there' is "$(sql 'SELECT text FROM notes')" before
for table in sessions sign_in_steps sign_in_flows one_time_codes; do
    check "going back: nothing old in $table" is "$(sql "SELECT count(*) FROM $table")" 0
done
check 'going back: a revoked token stays revoked' is \
    "$(sql "SELECT string_agg(name, ',' ORDER BY name) FROM api_tokens WHERE revoked_at IS NULL")" 'also kept,kept'
check 'going back: a used recovery code stays used' is \
    "$(sql "SELECT string_agg(convert_from(code_hash, 'UTF8'), ',' ORDER BY code_hash) FROM recovery_codes WHERE length(code_hash) < 32")" \
    'also kept,kept'
check 'going back: many recovery codes stay' is \
    "$(sql "SELECT count(*) FROM recovery_codes WHERE length(code_hash) = 32")" 5000

ask apply 1.5.5 >/dev/null
until [ "$(ask status | jq -r .status.run.step)" = replace ]; do sleep 0.1; done
sudo pkill -KILL -f "^$PWD/$helper$"
# systemd ends the commands of the helper with it. The brackets keep this command from finding itself.
sudo pkill -KILL -f -- "[-]-project-directory $folder --file" || true
start_helper
check 'interrupted update: the old version comes back' is "$(outcome)" recovered
check 'interrupted update: the reason' is "$(jq -r .status.run.reason "$work/status")" 'The update was interrupted'
check 'interrupted update: the old image runs' is "$(running management)" "$image@$old"
check 'interrupted update: the data is there' is "$(sql 'SELECT text FROM notes')" before
echo 'ALL PASSED'
