#!/usr/bin/env bash
# Run session cases in the disposable laboratory. The controller is a stock client, the target the one that lab.sh put there.
# Usage: cases.sh [case ...]   (default: direct)
# LAB_HBBS=1 uses the changed hbbs (hbbs.yaml), LAB_RELAYS=1 adds a second relay (relays.yaml, needs LAB_HBBS=1),
# LAB_OUT names another folder for the results.
# A session counts as working only if text typed in the controller window
# creates a file on the target.
set -euo pipefail
LAB="$(cd "$(dirname "$0")" && pwd)"
OUT="${LAB_OUT:-$LAB/target/results}"
PASSWORD=lab-Synthetic-1
PAIRS=500
FREE_RELAY=proteodesk-lab-free-relay
PYTHON=python@sha256:3ed2b2d6f92e4b4fce1ae0ea0e6759f05799626387ec288962e947565ab7d3dc # As in hbbs.yaml.
WRONG_KEY="AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
UI_LOG=/root/.local/share/logs/RustDesk/flutter_ffi/rustdesk_rCURRENT.log
export LAB_ALWAYS_USE_RELAY=N
mkdir -p "$OUT"
compose() { docker compose -f "$LAB/compose.yaml" ${LAB_HBBS:+-f "$LAB/hbbs.yaml"} ${LAB_RELAYS:+-f "$LAB/relays.yaml"} "$@"; }
in_controller() { compose exec -T controller "$@" 2>/dev/null; }
in_target() { compose exec -T target "$@" 2>/dev/null; }
failures=0
report() { # name expected actual detail
  local verdict=PASS
  [ "$2" = "$3" ] || { verdict=FAIL; failures=$((failures + 1)); }
  echo "$verdict | $1 | expected=$2 | actual=$3 | $4" | tee -a "$OUT/session-cases.txt"
}
# The target starts its video service only after a successful login.
video_starts() { in_target sh -c 'cat /root/.local/share/logs/*Desk/server/*.log | grep -c "initial quality"' || true; }
ui_log() { in_controller cat "$UI_LOG" || true; } # a new file per client process
launch() { # password
  in_controller pkill -f 'rustdesk --connect' || true
  sleep 1
  in_target rm -f /tmp/typed || true
  compose exec -d controller sh -c "rustdesk --connect $TARGET_ID --password '$1' >/tmp/connect.log 2>&1"
}
# After a restart hbbs first does not listen yet, then reports a peer as offline until its next heartbeat.
connect() { # password
  local started=$SECONDS i
  for i in 1 2 3 4 5 6 7 8; do
    launch "$1"; sleep 5
    ui_log | grep -qE 'desktop is offline|Failed to connect to hbbs:21116: Connection refused' || break
  done
  WAITED="ready after $((SECONDS - started))s, attempts=$i"
}
# Where the pointer and the keyboard of the target are, to explain text that does not arrive.
note_input() { # moment
  { echo "$(date -u +%T) $1"; in_target sh -c 'xdotool getmouselocation; xdotool getwindowfocus getwindowname; xdotool search --onlyvisible --name . getwindowname %@ getwindowgeometry %@'; } >>"$OUT/typing.txt" 2>&1 || true
}
# The pointer moves before the click. When it already rests on the spot, the client can send the click without a position:
# a mouse move of its own at the start of the session (0,0) counts as the move of the user, and the click lands there.
type_marker() { # prints session | none
  local i
  note_input "before the text"
  for i in 1 2 3 4 5; do
    in_controller sh -c 'w=$(xdotool search --onlyvisible --name "Remote Desktop" | head -1); [ -n "$w" ] && xdotool windowactivate $w mousemove 200 230 sleep 0.1 mousemove 250 200 click 1 && sleep 0.5 && xdotool type --delay 80 "echo ok > /tmp/typed" && xdotool key Return' || true
    sleep 1
    note_input "after attempt $i"
    if [ "$(in_target cat /tmp/typed || true)" = ok ]; then echo session; return; fi
    sleep 2
  done
  shot typing-failed
  in_target import -window root /tmp/case.png && compose cp "target:/tmp/case.png" "$OUT/typing-failed-target.png" >/dev/null 2>&1
  echo none
}
path_type() { ui_log | grep -oE '(TCP punch|Relay|UDP|IPv6|WebRTC|Local)[A-Za-z ]* secure_connection ok' | tail -1 || true; }
shot() { in_controller import -window root /tmp/case.png && compose cp "controller:/tmp/case.png" "$OUT/$1.png" >/dev/null 2>&1; }
recreate_hbbs() { LAB_ALWAYS_USE_RELAY="$1" compose up -d --no-build --no-deps hbbs hbbr >/dev/null 2>&1; }
# The client only draws some reasons and does not log them, so the picture is read as well.
shown() { ui_log; in_controller sh -c 'import -window root -resize 300% png:- | tesseract stdin stdout' || true; }
# A refusal means: no login on the target, and the client gives the expected reason. No login alone can have any reason.
refusal() { # name password reason
  local before after reason result=refused
  before="$(video_starts)"; launch "$2"; sleep 10; shot "$1"; reason="$(shown)"; after="$(video_starts)"
  grep -qiF "$3" <<<"$reason" || result="refused without the reason"
  [ "$before" = "$after" ] || result=session
  report "$1" refused "$result" "expected reason: $3; given: $(grep -iE 'mismatch|offline|wrong|Connection closed' <<<"$reason" | tail -1 | sed -E 's/.*\] //' | cut -c1-140)"
}

case_direct() { connect "$PASSWORD"; local r; r=$(type_marker); shot direct; report direct session "$r" "$(path_type); $WAITED"; }
case_relay() {
  local r before lost
  recreate_hbbs Y; before="$(paired hbbr)"; lost="$(unpaired)"; connect "$PASSWORD"; r=$(type_marker); shot relay
  [ "$(paired hbbr)" -gt "$before" ] || r="$r without a pair in hbbr"
  lost=$(($(unpaired) - lost)); [ "$lost" = 0 ] || r="$r, hbbr lost $lost pairs"
  report relay session "$r" "$(path_type); $WAITED"
}
# Both sides of a pair ask hbbr with the same ID. The first one waits, the second one gets the pair. Two that wait are a lost pair.
unpaired() { compose logs --no-color hbbr | { grep -oE 'New relay request [^ ]+' || true; } | sort | uniq -d | wc -l; }
lost_pairs() { # address
  docker run --rm --network proteodesk-lab_lab -v "$LAB/pairs.py:/pairs.py:ro" "$PYTHON" python /pairs.py "$1" "$(in_controller rustdesk --option key | tail -1)" "$PAIRS"
}
case_pairs() {
  local lost
  lost="$(lost_pairs hbbr)" || lost="no answer"
  report pairs "0 lost" "$lost lost" "$PAIRS relayed connections whose two sides arrive at the same moment"
  [ -z "${LAB_HBBS:-}" ] || return 0
  # Shows why compose.yaml keeps the stock hbbr on one processor. How many it loses is luck, so this is no check.
  docker run -d --rm --name "$FREE_RELAY" --network proteodesk-lab_lab -v proteodesk-lab_server-data:/root "$(docker inspect -f '{{.Config.Image}}' "$(compose ps -q hbbr)")" hbbr -k _ >/dev/null
  sleep 2
  lost="$(lost_pairs "$FREE_RELAY")" || lost="no answer"
  docker rm -f "$FREE_RELAY" >/dev/null
  echo "note | the stock hbbr on all processors | $lost of $PAIRS lost" | tee -a "$OUT/session-cases.txt"
}
case_wrong-password() { refusal wrong-password wrong-password 'Wrong password'; }
case_wrong-key() {
  local key; key="$(in_controller rustdesk --option key | tail -1)"
  in_controller rustdesk --option key "$WRONG_KEY"; sleep 1
  refusal wrong-key "$PASSWORD" 'Key mismatch'
  in_controller rustdesk --option key "$key"
}
case_restart() { recreate_hbbs N; compose restart hbbs hbbr >/dev/null 2>&1; connect "$PASSWORD"; local r; r=$(type_marker); shot server-restart; report server-restart session "$r" "$(path_type); $WAITED"; }
case_offline() {
  compose stop -t 2 target >/dev/null 2>&1; sleep 31 # hbbs REG_TIMEOUT is 30 s
  launch "$PASSWORD"; sleep 6; shot offline
  local r=unknown; ui_log | grep -q 'desktop is offline' && r=refused
  report offline-peer refused "$r" "$(ui_log | grep 'is offline' | tail -1 | sed -E 's/.*\] //')"
  compose start target >/dev/null 2>&1
}
paired() { compose logs --no-color "$1" | grep -c 'got paired' || true; }
through() { # name relay
  local main west r used=""
  main="$(paired hbbr)"; west="$(paired hbbr-west)"
  connect "$PASSWORD"; r=$(type_marker); shot "$1"
  [ "$(paired hbbr)" = "$main" ] || used="$used hbbr"
  [ "$(paired hbbr-west)" = "$west" ] || used="$used hbbr-west"
  report "$1" "session through $2" "$r through${used:- none}" "$(path_type); $WAITED"
}
case_relay-regions() {
  local address settle=8 # hbbs looks at the relays every 3 seconds and waits up to 3 seconds
  address="$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$(compose ps -q target)")"
  mkdir -p "$LAB/target"
  echo '{ "regions": [{ "name": "west", "networks": ["'"$address"'/32"], "relays": ["hbbr-west:21117"] }] }' >"$LAB/target/regions.json"
  compose up -d --no-build --no-deps hbbr hbbr-west
  recreate_hbbs Y; sleep "$settle"
  through region-preferred hbbr-west
  compose stop -t 2 hbbr-west; sleep "$settle"
  through region-fallback hbbr
  compose start hbbr-west; sleep "$settle"
  through region-recovery hbbr-west
  compose logs --no-color --timestamps hbbr hbbr-west >"$OUT/relays.log"
}
case_no-internet() {
  local r=blocked
  if in_controller nc -z -w 3 1.1.1.1 443; then r=reachable; fi
  report no-internet blocked "$r" "outbound TCP to a public address from the controller"
}

TARGET_ID="$(in_target lab-client --get-id | tail -1)"
echo "# run $(date -u +%Y-%m-%dT%H:%M:%SZ)" >> "$OUT/session-cases.txt"
for c in "${@:-direct}"; do "case_$c"; done
exit "$((failures > 0))"
