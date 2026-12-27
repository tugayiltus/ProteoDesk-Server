#!/usr/bin/env bash
# Moves the stock server of the laboratory to the servers of this repository and back, below two stock clients that keep their
# settings. Run after ../lab/lab.sh up and ../lab/configure.sh, with hbbs and hbbr from ../lab/build-hbbs.sh.
set -euo pipefail
# shellcheck source=common.sh
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
LAB=$MANAGEMENT/tests/lab
export LAB_OUT=${LAB_OUT:-$work/lab}
SERVERS=proteodesk-migration-servers
old=/var/lib/docker/volumes/proteodesk-lab_server-data/_data

finish() {
    code=$?
    trap - EXIT
    if [ "$code" != 0 ]; then
        echo '--- last command'
        tail -n 40 "$work/last" || true
        echo '--- services'
        compose logs --tail 60 || true
    fi
    remove_all || true
    exit "$code"
}
trap finish EXIT

relay=N
lab() { LAB_ALWAYS_USE_RELAY=$relay docker compose --file "$LAB/compose.yaml" "$@"; }
client() { lab exec -T "$@" 2>/dev/null; }
# All that a client knows of its server and of itself.
settings() {
    local machine
    for machine in target controller; do
        client "$machine" rustdesk --get-id | tail -1
        client "$machine" rustdesk --option custom-rendezvous-server | tail -1
        client "$machine" rustdesk --option key | tail -1
    done
}
pairs() { # program that prints the log of hbbr
    "$1" | { grep -c 'got paired' || true; }
}
session() { # how it must run (direct | relayed), program that prints the log of hbbr
    local before new
    before=$(pairs "$2")
    if [ "$1" = direct ]; then
        "$LAB/delay.sh" on || return 1
        "$LAB/cases.sh" direct || { "$LAB/delay.sh" off; return 1; }
        "$LAB/delay.sh" off || return 1
    else
        "$LAB/cases.sh" direct || return 1
    fi
    new=$(($(pairs "$2") - before))
    if [ "$1" = direct ]; then
        is "$new" 0
    else
        [ "$new" -gt 0 ] || { echo '  hbbr saw no pair'; return 1; }
    fi
}
old_log() { docker logs proteodesk-lab-hbbr-1 2>&1; }
new_log() { compose logs --no-log-prefix hbbr 2>&1; }
old_relays() { # Y | N
    relay=$1
    lab up --detach --no-build --no-deps hbbs >/dev/null 2>&1
}
new_relays() { # Y | N
    set_site ALWAYS_USE_RELAY "$1"
    compose up --detach --no-deps hbbs >/dev/null 2>&1
}

echo '--- build'
mkdir -p "$LAB_OUT"
build_management
docker build --quiet --file "$FILES/servers.Dockerfile" --tag "$SERVERS" "$LAB/target/hbbs" >/dev/null
install_site "$SERVERS" proteodesk-lab_lab

echo '--- stock servers'
before_settings=$(settings)
check 'both clients have an ID, a server and a key' is "$(grep -c . <<<"$before_settings")" 6
check 'a direct session' session direct old_log
old_relays Y
check 'a relayed session' session relayed old_log
broken 'a relayed session counts as a direct one' session direct old_log
old_relays N

from_lab=(--source "$old" --hbbs proteodesk-lab-hbbs-1 --hbbr proteodesk-lab-hbbr-1)
check 'the inventory passes' inventory "${from_lab[@]}"
cat "$work/last"
lab stop hbbs hbbr >/dev/null 2>&1
broken 'the clients work without a server' "$LAB/cases.sh" direct
old_rows=$(peers rows "$old")
old_key=$(public_key "$old")
devices=$(wc -l <<<"$old_rows")
check 'both clients are devices of the server' [ "$devices" -ge 2 ]
check 'backup' migration backup "${from_lab[@]}" --to "$backups"
backup=$(sudo find "$backups" -mindepth 1 -maxdepth 1)
check 'rehearsal with the new programs' migration rehearse "${from_lab[@]}" --installation "$site" --owner root

echo '--- move'
move=(--source "$old" --installation "$site" --backup "$backup")
check 'the move passes' migration migrate "${move[@]}" --owner root
cat "$work/last"
check 'the new server has the key' is "$(public_key "$data")" "$old_key"
check 'a direct session through the new servers' session direct new_log
new_relays Y
check 'a relayed session through the new servers' session relayed new_log
new_relays N
check 'the new server has the same devices' is "$(peers rows "$data")" "$old_rows"
check 'the clients have the settings from before' is "$(settings)" "$before_settings"
check 'they are in the management service, unverified' is "$(service devices | cut -d' ' -f2- | sort | uniq -c | xargs)" "$devices root False False None"

echo '--- way back'
check 'the way back passes' migration back "${move[@]}" --start proteodesk-lab-hbbs-1 --start proteodesk-lab-hbbr-1
check 'the new servers stand still' is "$(compose ps --services --status running | sort | paste -sd ' ' -)" 'database management'
check 'a direct session through the stock servers' session direct old_log
old_relays Y
check 'a relayed session through the stock servers' session relayed old_log
check 'the stock server has the same devices' is "$(peers rows "$old")" "$old_rows"
check 'the clients have the settings from before' is "$(settings)" "$before_settings"

echo '--- enrollment of an imported device'
target=$(client target rustdesk --get-id | tail -1)
record() { sql "SELECT id, uuid FROM devices WHERE rustdesk_id = '$target'"; }
imported=$(record)
client target rustdesk --option api-server http://management:21114
token=$(service token)
check 'the target enrolls with a token' client target rustdesk --deploy --token "$token"
check 'it is the imported record' is "$(record)" "$imported"
check 'the record is enrolled and not yet verified' is "$(service devices | grep "^$target ")" "$target root True False None"
check 'no other record came' is "$(sql 'SELECT count(*) FROM devices')" "$devices"
echo 'All checks passed.'
