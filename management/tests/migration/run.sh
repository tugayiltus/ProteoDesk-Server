#!/usr/bin/env bash
# Tests oss-inventory.sh and oss-migrate.sh with a stock server that has synthetic devices: what they report and refuse,
# that nothing gets lost, and that every step can be interrupted. clients.sh does the same with real clients.
set -euo pipefail
# shellcheck source=common.sh
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
DEVICES=40
OLD=proteodesk-migration-old
OLD_LABEL=proteodesk-migration-old
old=$area/stock/old

finish() {
    code=$?
    trap - EXIT
    if [ "$code" != 0 ]; then
        echo '--- last command'
        tail -n 40 "$work/last" || true
        echo '--- services'
        compose logs --tail 30 || true
    fi
    docker ps --all --quiet --filter "label=$OLD_LABEL" | xargs --no-run-if-empty docker rm --force >/dev/null || true
    docker network rm "$PROJECT" >/dev/null 2>&1 || true
    remove_all || true
    exit "$code"
}
trap finish EXIT

old_server() { # name, program, arguments...
    docker create --name "$1" --label "$OLD_LABEL" --network none --env ALWAYS_USE_RELAY=N --volume "$old:/root" "$STOCK" "${@:2}" >/dev/null
}
until_logged() { # container, text
    for _ in $(seq 60); do
        [[ $(docker logs "$1" 2>&1) != *"$2"* ]] || return 0
        sleep 1
    done
    return 1
}
from_old=(--source "$old" --hbbs "$OLD-hbbs" --hbbr "$OLD-hbbr")
to_site=(--source "$old" --installation "$site")
rehearse() { migration rehearse "${from_old[@]}" --installation "$site" --owner root; }
migrate() { migration migrate "${to_site[@]}" --owner root --backup "$backup" "$@"; }
go_back() { migration back "${to_site[@]}" --backup "$backup" "$@"; }
new_backup() {
    sleep 1 # The name of a backup has its second.
    migration backup "${from_old[@]}" --to "$backups" && backup=$(sudo find "$backups" -mindepth 1 -maxdepth 1 | sort | tail -1)
}

old_unchanged() { is "$(fingerprint "$old")" "$old_files"; }
# The servers write settings of their own into .config, with nothing of the old server.
site_empty() { is "$(sudo find "$data" -mindepth 1 -path "$data/.config" -prune -o -print)" ''; }
in_database() { sql 'SELECT rustdesk_id, uuid FROM devices'; }
all_imported() { is "$(in_database | LC_ALL=C sort)" "$(peers expected "$backup/files" | LC_ALL=C sort)"; }
none_imported() { is "$(sql 'SELECT count(*) FROM devices')" 0; }
# No key, no proof, no group, no policy, and one record of the import for each device.
without_trust() {
    is "$(sql 'SELECT count(*) FROM devices WHERE coalesce(public_key, enrolled_at::text, verified_at::text, device_group_id::text, strategy_id::text) IS NOT NULL')" 0 &&
        is "$(sql 'SELECT count(*) FROM device_policies')" 0 &&
        is "$(sql "SELECT count(*) FROM audit_events WHERE action = 'device.import'")" "$(sql 'SELECT count(*) FROM devices')" &&
        is "$(service devices | cut -d' ' -f2- | sort -u)" 'root False False None'
}
running() { compose ps --services --status running | sort | paste -sd ' ' -; }
new_server_has_all() {
    is "$(peers rows "$data")" "$old_rows" && is "$(public_key "$data")" "$old_key" &&
        [[ $(compose logs --no-log-prefix hbbs) == *"Key: $old_key"* ]] && is "$(running)" 'database hbbr hbbs management'
}
servers_stand_still() { is "$(running)" 'database management'; }
nothing_left() {
    is "$(sudo find /run -maxdepth 1 -name 'proteodesk-look.*')" '' && is "$(sudo find "$site" "$backups" -name '*.partial' -o -name '.oss-*' ! -name '.oss-migration.lock' -o -name '.rustdesk-backup.*')" '' &&
        is "$(docker ps --all --quiet --filter label=org.proteodesk.rehearsal)" ''
}

echo '--- build'
build_management
docker network create "$PROJECT" >/dev/null
install_site "$STOCK" "$PROJECT"
service user ada

echo '--- the old server'
sudo mkdir -p "$old"
old_server "$OLD-hbbs" hbbs -r hbbr:21117 -k _
old_server "$OLD-hbbr" hbbr -k _
docker start "$OLD-hbbs" >/dev/null
until_logged "$OLD-hbbs" 'Listening on tcp/udp'
docker stop "$OLD-hbbs" >/dev/null
peers fill "$old" "$DEVICES"
check 'the last devices are only in the write-ahead log' sudo test -s "$old/db_v2.sqlite3-wal"
sudo tee "$old/notes.txt" >/dev/null <<<synthetic
docker start "$OLD-hbbs" "$OLD-hbbr" >/dev/null
until_logged "$OLD-hbbr" 'Listening on tcp'
sleep 5 # hbbs opens its database right after the start.
old_key=$(public_key "$old")
private_key=$(sudo cat "$old/id_ed25519")

echo '--- inventory'
old_files=$(fingerprint "$old")
check 'the inventory of a running server passes' inventory "${from_old[@]}"
for text in 'version: 1.1.16' "public key: $old_key" "devices: $DEVICES" 'hbbs:relay-servers=hbbr' 'hbbs:key=required' 'hbbr:port=21117' \
    'cannot use: 1.' 'column note of 1 devices' "column info of $DEVICES devices" 'other file: notes.txt' 'running: hbb'; do
    check "it says: $text" says "$text"
done
check 'it changes nothing' old_unchanged
broken 'it says another number of devices' says 'devices: 0'
check 'a private key among the options is accepted' inventory --source "$old" --hbbs-options "-r hbbr -k $private_key" --hbbr-options "--key=$private_key"
check 'it counts as a required key' says 'hbbs:key=required'
hidden() { ! grep -qF -- "${private_key:0:20}" "$work/scripts.log"; }
check 'no output has the private key' hidden
check 'another key among the options stands against a move' refused 'name another key' inventory --source "$old" --hbbs-options "-k $(openssl rand -base64 32)"
check 'the folder must have a server' refused 'has no files of a server' inventory --source "$site"
check 'a container of another folder is refused' refused 'does not use' inventory --source "$data" --hbbs "$OLD-hbbs"
check 'no option is needed for a look' inventory --source "$old"
check 'options that are not known are named' says 'start options of hbbs are not known'

echo '--- rehearsal'
check 'a rehearsal beside the running server passes' rehearse
check 'it says how many devices came' says "added=$((DEVICES - 1)) known=0 taken=0 unusable=1"
check 'it does not import' none_imported
check 'it puts no file into the installation' site_empty
check 'it leaves the old server alone' old_unchanged
check 'it leaves nothing behind' nothing_left

echo '--- refusals'
check 'no backup of a running server' refused 'a running server uses' new_backup
docker stop "$OLD-hbbs" >/dev/null
check 'nor while only hbbr runs' refused 'a running server uses' new_backup
docker stop "$OLD-hbbr" >/dev/null
old_files=$(fingerprint "$old")
old_rows=$(peers rows "$old")
check 'every device is there before' is "$(wc -l <<<"$old_rows")" "$DEVICES"
check 'backup' new_backup
check 'the backup changes nothing' old_unchanged
check 'the backup has the same devices' is "$(peers rows "$backup/files")" "$old_rows"
check 'only root can read the backup' is "$(sudo find "$backup" -perm /077)" ''

sudo cp -a "$old" "$work/old.kept"
restore_old() { sudo rm -rf "${area:?}/stock/old" && sudo cp -a "$work/old.kept" "$old" && old_files=$(fingerprint "$old"); }
docker start "$OLD-hbbs" >/dev/null
check 'no move while the old server runs' refused 'a running server uses' migrate
docker stop "$OLD-hbbs" >/dev/null
restore_old
peers note "$old"
check 'no move when the old server changed after the backup' refused 'changed after the backup' migrate
restore_old
sudo cp -a "$backup" "$area/damaged"
sudo tee -a "$area/damaged/files/id_ed25519" >/dev/null <<<x
check 'no move with a damaged backup' refused 'is damaged' migration migrate "${to_site[@]}" --owner root --backup "$area/damaged"
check 'no move for somebody without the role' refused 'no active global administrator' migration migrate "${to_site[@]}" --owner ada --backup "$backup"
set_site RELAY relay.example.test
compose create hbbs hbbr >/dev/null 2>&1
check 'no move to other start options' refused 'new: hbbs:relay-servers=relay.example.test' migrate
set_site RELAY hbbr:21117
compose create hbbs hbbr >/dev/null 2>&1
sudo tee "$data/id_ed25519" >/dev/null <<<earlier
check 'no move over an existing key' refused 'already has a key pair' migrate
check 'the existing key is still there' is "$(sudo cat "$data/id_ed25519")" earlier
check 'nothing was imported so far' none_imported
check 'nor changed in the old server' old_unchanged

echo '--- move'
check 'the move with --replace passes' migrate --replace
check 'the new server has the key and all devices' new_server_has_all
check 'all usable devices are imported' all_imported
check 'without any trust' without_trust
check 'the old server is unchanged' old_unchanged
check 'the replaced key is kept' is "$(sudo cat "$site/oss-migration/before/id_ed25519")" earlier
check 'a second run passes' migrate
check 'it says that there is nothing to do' says 'already done'
check 'the new server still has all' new_server_has_all
compose stop hbbs hbbr >/dev/null 2>&1
peers drop "$data"
sudo sed -i 's/^step=done$/step=start/' "$site/oss-migration/state"
broken 'a device is missing on the new server' new_server_has_all
check 'the script notices a missing device too' refused '1 devices are missing' migrate

echo '--- way back'
check 'the way back passes' go_back --start "$OLD-hbbs" --start "$OLD-hbbr"
check 'the new servers stand still' servers_stand_still
check 'the earlier key is back in the installation' is "$(sudo cat "$data/id_ed25519")" earlier
check 'the old server runs' is "$(docker ps --quiet --filter "label=$OLD_LABEL" | wc -l)" 2
check 'it has all devices' is "$(peers rows "$old")" "$old_rows"
check 'and its key' is "$(public_key "$old")" "$old_key"
check 'a second way back changes nothing' go_back
check 'imported devices stay without trust' without_trust
docker stop "$OLD-hbbs" "$OLD-hbbr" >/dev/null
sudo rm "${data:?}/id_ed25519"
restore_old
check 'another move after the way back' migrate
check 'the import knows all devices' says "added=0 known=$((DEVICES - 1))"
check 'no device is there twice' all_imported
# The write-ahead log can have every page, and SQLite would then read all devices from it.
sudo rm -f "$old/db_v2.sqlite3-wal"
sudo tee "$old/db_v2.sqlite3" >/dev/null <<<damaged
check 'a damaged old server is not taken back silently' refused 'are not usable' go_back
sudo chmod 777 "$area/stock"
check 'nothing is written below a folder that others can change' refused "can change the folder $area/stock." go_back --replace
sudo chmod 755 "$area/stock"
check 'with --replace it gets the files of the backup' go_back --replace
check 'they are those from before' is "$(peers rows "$old")" "$old_rows"
restore_old
check 'the installation is empty again' site_empty

echo '--- links in a folder that the user of the server can write'
# The scripts as they were without the protection.
sudo cp -a "$MANAGEMENT/deploy" "$work/unprotected"
cat >"$work/without.sh" <<'END'
SOURCE_FILES+=("$DATABASE_FILE-journal")
refuse_links() { :; }
refuse_open_path() { :; }
has_journal() { return 1; }
foreign_parts() { echo 0; }
run_without_rights() { "$@"; }
query() { sqlite3 -safe -init /dev/null -batch -noheader -bail "$1/$DATABASE_FILE" "PRAGMA trusted_schema=OFF; $2"; }
put_files() { # folder
    local name
    for name in $(present_files "$backup/files"); do
        cp "$backup/files/$name" "$1/.$name.partial"
        mv "$1/.$name.partial" "$1/$name"
    done
}
END
sudo sed -i "/^migrate() {\$/e cat '$work/without.sh'" "$work/unprotected/oss-migrate.sh"
sudo sed -i "/^open_source\$/e cat '$work/without.sh'" "$work/unprotected/oss-inventory.sh"
unprotected() { # command...
    local scripts=$work/unprotected
    "$@"
}
check 'the unprotected scripts are changed' is "$(sudo grep -l '^refuse_links() { :; }' "$work"/unprotected/oss-*.sh | wc -l)" 2
mkdir "$work/victims"
victim=$work/victims/victim
new_victim() { sudo tee "$victim" >/dev/null <<<'belongs to somebody else' && sudo chown 12345:12345 "$victim"; }
victim_unchanged() { is "$(sudo cat "$victim") $(stat -c %u:%g "$victim")" 'belongs to somebody else 12345:12345'; }
trap_at() { sudo ln -s "$1" "$2"; }
new_victim
for name in id_ed25519 db_v2.sqlite3; do
    trap_at "$victim" "$data/$name"
    check "a link at $name of the installation is refused" refused 'is a link' migrate --replace
    check 'its target is unchanged' victim_unchanged
    sudo rm "${data:?}/${name:?}"
done
trap_at "$victim" "$data/id_ed25519"
broken 'a link at a final path is refused' unprotected refused 'is a link' migrate --replace
check 'the unprotected way back passes' unprotected go_back
sudo rm "${data:?}/id_ed25519"
trap_at "$victim" "$data/.id_ed25519.partial"
unprotected migrate || true
broken 'the target of a link at a partial file is unchanged' victim_unchanged
check 'the unprotected way back passes' unprotected go_back
new_victim
trap_at "$victim" "$data/.id_ed25519.partial"
check 'a link at that name does not matter' migrate
check 'its target is unchanged' victim_unchanged
check 'the way back passes' go_back
sudo rm "${data:?}/.id_ed25519.partial"
sudo mv "$old/id_ed25519.pub" "$work/victims/key.pub"
trap_at "$work/victims/key.pub" "$old/id_ed25519.pub"
check 'a link in the old server is refused by the inventory' refused 'is a link' inventory "${from_old[@]}"
check 'by the backup' refused 'is a link' new_backup
check 'and by the move' refused 'is a link' migrate
broken 'a link in the old server is refused' unprotected refused 'is a link' inventory "${from_old[@]}"
restore_old

echo '--- folders that others than root can change'
to_shared() { migration backup "${from_old[@]}" --to "$area/shared/of-root/backups"; }
sudo mkdir -p "$area/shared/of-root"
sudo chmod 777 "$area/shared"
check 'a folder above the backup that others can write is refused' refused "can change the folder $area/shared." to_shared
check 'nothing was written there' is "$(sudo find "$area/shared" -type f)" ''
broken 'a folder above the backup that others can write is refused' unprotected refused 'can change the folder' to_shared
sudo chmod 755 "$area/shared"
sudo chown 12345 "$area/shared"
check 'so is one that belongs to somebody else' refused "can change the folder $area/shared." to_shared
sudo cp -a "$site" "$area/shared/site"
check 'and one above the installation' refused "can change the folder $area/shared." \
    migration migrate --source "$old" --installation "$area/shared/site" --owner root --backup "$backup"
sudo chown root "$area/shared"
sudo chmod 1777 "$area/shared"
# The name of a backup is its second, and the unprotected script above has made one.
sleep 1
check 'a folder like /tmp is good enough' to_shared

# The check of a folder that belongs to the user of a server, alone.
cat >"$work/path.sh" <<'END'
set -euo pipefail
. "$1/recovery.sh"
. "$1/oss-source.sh"
refuse_open_path "$2" server
END
server_path() { run_script bash "$work/path.sh" "$scripts" "$1"; } # path
weaker() { # command...
    local scripts=$work/weaker
    "$@"
}
sudo cp -a "$MANAGEMENT/deploy" "$work/weaker"
sudo sed -i -e 's/\[ -n "$sticky" \] || return 0/return 0/' -e '/ is a link\. Nothing goes through it"$/d' "$work/weaker/oss-source.sh"
sudo mkdir "$area/shared/of-server"
sudo chown 12345 "$area/shared/of-server"
check 'a folder of a server below folders of root is accepted' server_path "$old"
check 'one of somebody else below a folder like /tmp is refused' refused "can change the folder $area/shared/of-server." server_path "$area/shared/of-server"
broken 'one of somebody else below a folder like /tmp is refused' weaker refused 'can change the folder' server_path "$area/shared/of-server"
trap_at "$area/stock" "$area/link"
check 'a path with a link is refused' refused 'is a link' server_path "$area/link/old"
broken 'a path with a link is refused' weaker refused 'is a link' server_path "$area/link/old"

echo '--- databases that no server made'
for part in view trigger; do
    sudo cp -a "$old" "$work/with-$part"
    peers "$part" "$work/with-$part"
    check "a database with a $part is refused by the inventory" refused 'has views, triggers or tables' inventory --source "$work/with-$part"
    check 'and by the backup' refused 'has views, triggers or tables' migration backup --source "$work/with-$part" --to "$backups"
    broken "a database with a $part is refused" unprotected refused 'has views, triggers or tables' inventory --source "$work/with-$part"
done
# Not empty, because SQLite takes an empty file as one that is not there.
victim=$area/of-root
sudo tee "$victim" >/dev/null <<<'belongs to root'
sudo cp -a "$old" "$work/with-journal"
peers journal "$work/with-journal" "$victim"
sudo cp -a "$work/with-journal" "$work/with-journal.kept"
check 'a database with a journal is refused by the inventory' refused 'stop it cleanly' inventory --source "$work/with-journal"
check 'and by the backup' refused 'stop it cleanly' migration backup --source "$work/with-journal" --to "$backups"
check 'the file that the journal names is still there' sudo test -e "$victim"
check 'the journal too' is "$(fingerprint "$work/with-journal")" "$(fingerprint "$work/with-journal.kept")"
unprotected inventory --source "$work/with-journal" || true
broken 'the file that the journal names is still there' sudo test -e "$victim"

mkdir "$work/bin"
sudo mkdir "$area/bin"
sudo tee "$area/bin/sqlite3" >/dev/null <<END
#!/bin/sh
echo "\$(id -u) \$(id -g) \$(id -G) \$PWD" >>"$area/users"
exec /usr/bin/sqlite3 "\$@"
END
sudo chmod 755 "$area/bin/sqlite3"
users_of_sqlite() { # The first call only asks for the safe mode, without a database.
    sudo install -m 666 /dev/null "$area/users"
    run_script env "PATH=$area/bin:$PATH" "$scripts/oss-inventory.sh" --source "$old" && [ "$(wc -l <"$area/users")" -gt 5 ] || return 1
    local user group groups folder
    read -r user group groups folder < <(tail -n +2 "$area/users" | sed 's/look\..*/look/' | sort -u | paste -sd ' ' -)
    [ "$user" -ge 2000000000 ] && is "$group $groups $folder" "$user $user /run/proteodesk-look"
}
check 'sqlite3 reads the database without the rights of root, beside no other file' users_of_sqlite
broken 'sqlite3 reads the database without the rights of root' unprotected users_of_sqlite
sudo tee "$area/bin/hbbs" >/dev/null <<END
#!/bin/sh
echo "\$(id -u) \$(id -g) \$(id -G) \$(wc -l </proc/net/route) \$(cut -d ' ' -f 6 /proc/self/stat)" >>"$area/users"
echo 'hbbs 1.2.3'
END
sudo chmod 755 "$area/bin/hbbs"
user_of_hbbs() { # Without a network the list of routes is empty or only its header. The number of a session from outside is 0.
    sudo install -m 666 /dev/null "$area/users"
    inventory --source "$old" --hbbs-program "$area/bin/hbbs" && says 'version: 1.2.3' || return 1
    local user group groups routes session
    read -r user group groups routes session <"$area/users"
    [ "$user" -ge 2000000000 ] && [ "$session" -gt 0 ] && [ "$routes" -le 1 ] && is "$group $groups" "$user $user"
}
check 'the old hbbs tells its version without the rights of root, a network and a terminal' user_of_hbbs
broken 'the old hbbs tells its version without the rights of root' unprotected user_of_hbbs
sudo tee "$area/bin/hbbs" >/dev/null <<'END'
#!/bin/sh
trap '' TERM
sleep 30
echo 'hbbs 1.2.3'
END
hbbs_is_stopped() { inventory --source "$old" --hbbs-program "$area/bin/hbbs" && says 'version: unknown'; }
check 'an old hbbs that does not end is stopped' hbbs_is_stopped
broken 'an old hbbs that does not end is stopped' unprotected hbbs_is_stopped
sudo mkdir /run/proteodesk-look.999999999.killed
check 'an inventory after one that was killed' inventory --source "$old"
check 'leaves no copy behind' is "$(sudo find /run -maxdepth 1 -name 'proteodesk-look.*')" ''
cat >"$work/bin/sqlite3" <<'END'
#!/bin/sh
[ "$1" != -safe ] || { echo 'sqlite3: Error: unknown option: -safe' >&2; exit 1; }
exec /usr/bin/sqlite3 "$@"
END
chmod +x "$work/bin/sqlite3"
check 'an sqlite3 without a safe mode is refused' refused 'Version 3.37 or later is needed' run_script env "PATH=$work/bin:/usr/bin:/bin" "$scripts/oss-inventory.sh" --source "$old"
check 'nothing changed in the old server' old_unchanged
check 'nor in the installation' site_empty

echo '--- interruptions'
interrupted() { # command...: kills it before change number $at and says in $killed whether it got that far
    local code=0
    echo 0 >"$work/changes"
    sudo env "BASH_ENV=$FILES/interrupt.sh" "CHANGE_COUNTER=$work/changes" "KILL_AT=$at" "$MANAGEMENT/deploy/oss-migrate.sh" "$@" 2>&1 | cat >"$work/last" || code=$?
    case $code in
        0) killed='' ;;
        137) killed=yes ;;
        *) echo "FAIL exit code $code instead of an interruption before change $at" && exit 1 ;;
    esac
}
at=0 killed=yes
while [ -n "$killed" ]; do
    at=$((at + 1))
    interrupted backup "${from_old[@]}" --to "$backups"
done
check "a backup was interrupted before each of its $((at - 1)) changes" [ "$at" -gt 5 ]
check 'a new one passes' new_backup
check 'and leaves nothing behind' nothing_left
at=0 killed=yes
while [ -n "$killed" ]; do
    at=$((at + 1))
    interrupted rehearse "${from_old[@]}" --installation "$site" --owner root
done
check "a rehearsal was interrupted before each of its $((at - 1)) changes" [ "$at" -gt 5 ]
check 'the last one leaves nothing behind' nothing_left
check 'also not in the installation' site_empty

moved_well() { migration migrate "${to_site[@]}" --owner root --backup "$backup" && new_server_has_all && old_unchanged && all_imported && without_trust; }
back_well() { migration back "${to_site[@]}" --backup "$backup" && servers_stand_still && site_empty && old_unchanged; }
at=0 moves=yes ways=yes
while [ -n "$moves$ways" ]; do
    at=$((at + 1))
    killed=''
    [ -z "$moves" ] || interrupted migrate "${to_site[@]}" --owner root --backup "$backup"
    moves=$killed step=$(sudo sed -n 's/^step=//p' "$site/oss-migration/state" 2>/dev/null || true)
    if ! moved_well; then echo "FAIL the second run of a move that ended before change $at" && exit 1; fi
    killed=''
    [ -z "$ways" ] || interrupted back "${to_site[@]}" --backup "$backup"
    ways=$killed
    if ! back_well; then echo "FAIL the second run of a way back that ended before change $at" && exit 1; fi
    echo "  change $at: move interrupted: ${moves:-no} (step ${step:-none}), way back interrupted: ${ways:-no}"
done
check "a move and a way back were interrupted before each of up to $((at - 1)) changes" [ "$at" -gt 20 ]
check 'no output had the private key' hidden
echo 'All checks passed.'
