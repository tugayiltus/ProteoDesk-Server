#!/usr/bin/env bash
# The whole journey of a self-hosted installation without internet: set up with an older version, upgrade, restart.
# Every container is on one network. What a container sends out of it is recorded in target/outbound.log and refused.
# The clients are stock ones. With STANDALONE_CLIENT=built, the target is the ProteoDesk client of ../lab/build-client.sh.
# Then two more clients run that nobody gives a server: a ProteoDesk one, which must ask nobody outside, and a stock one.
# It changes the firewall of the computer as root and starts containers, so run it only on a test computer with Linux.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
LAB="$HERE/../lab"
ROOT="$(cd "$HERE/../../.." && pwd)"
OLD_COMMIT=512013d577d4cff5230c3271505a08a25072e3b8 # The last one before releases and update offers: two migrations fewer.
BRIDGE=pd-standalone
OUT="$HERE/target"
work="$(mktemp -d)"
user="$(id -u):$(id -g)"
export STANDALONE_CLIENT="${STANDALONE_CLIENT:-stock}"
export STANDALONE_WORK="$work" STANDALONE_USER="$user" STANDALONE_SERVICE="$OUT/old" STANDALONE_NEW="$OUT/new"
export STANDALONE_SERVERS="$OUT/old-servers" STANDALONE_NEW_SERVERS="$LAB/target/hbbs"
export STANDALONE_OUTBOUND="$OUT/outbound.log" PROTEODESK_SERVICE_SECRET="synthetic service secret, only for tests"
export API_URL=http://172.31.77.12:21114
mkdir -p "$OUT"
files=(-f "$LAB/compose.yaml" -f "$LAB/hbbs.yaml" -f "$HERE/compose.yaml")
case "$STANDALONE_CLIENT" in
  stock) ;;
  built) files+=(-f "$LAB/built.yaml") ;;
  *) echo "STANDALONE_CLIENT is stock or built" >&2; exit 64 ;;
esac
clients=(target controller)
if [ "$STANDALONE_CLIENT" = built ]; then
  export COMPOSE_PROFILES=alone # Also for the calls of journey.py.
  clients+=(alone alone-stock)
fi
compose() { docker compose "${files[@]}" "$@"; }

# The programs of the older version and of this one.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/management/api/target}"
git -C "$ROOT" worktree add --quiet --detach "$work/source" "$OLD_COMMIT"
for version in old new; do
  source="$ROOT"
  [ "$version" = new ] || source="$work/source"
  cargo build --locked --manifest-path "$source/management/api/Cargo.toml" --bin proteodesk-management
  cp "$CARGO_TARGET_DIR/debug/proteodesk-management" "$OUT/$version"
done
[ -x "$LAB/target/hbbs/hbbs" ] || "$LAB/build-hbbs.sh"
git -C "$work/source" submodule update --init --quiet
# Both versions are built in the same folder of this volume, and cargo would take the newer programs for the older source.
docker volume rm --force proteodesk-lab-target
"$work/source/management/tests/lab/build-hbbs.sh"
docker volume rm --force proteodesk-lab-target
mkdir -p "$STANDALONE_SERVERS"
cp "$work/source/management/tests/lab/target/hbbs/"{hbbs,hbbr} "$STANDALONE_SERVERS"
if cmp -s "$STANDALONE_SERVERS/hbbs" "$STANDALONE_NEW_SERVERS/hbbs"; then
  echo "the older hbbs is the same program as the new one" >&2
  exit 1
fi
git -C "$ROOT" worktree remove --force "$work/source"
(cd "$ROOT/management/web" && npm ci && npm run build)
(umask 077 && "$OUT/new" secrets-key >"$work/secrets-key")
"$LAB/lab.sh" up # Only for the image of the clients.
if [ "$STANDALONE_CLIENT" = built ]; then
  [ -x "$LAB/target/client/proteodesk" ] || "$LAB/build-client.sh"
  "$LAB/lab.sh" built
fi
"$LAB/lab.sh" down
compose pull --quiet --ignore-buildable database management caddy hbbs hbbr

way_out=(DOCKER-USER -i "$BRIDGE" ! -o "$BRIDGE" -j REJECT --reject-with icmp-net-unreachable)
to_computer=(INPUT -i "$BRIDGE" -m conntrack --ctstate NEW -j REJECT)
recorder=""
finish() {
  code=$?
  if [ "$code" != 0 ]; then
    compose logs --no-color --timestamps >"$OUT/containers.log" 2>&1 || true
    for client in "${clients[@]}"; do
      compose cp "$client:/root/.local/share/logs" "$OUT/$client" || true
    done
  fi
  compose down --volumes --remove-orphans --timeout 2 || true
  [ -z "$recorder" ] || sudo pkill -f "tcpdump -i $BRIDGE" || true
  sudo iptables -D "${way_out[@]}" || true
  sudo iptables -D "${to_computer[@]}" || true
  rm -rf "$work"
  exit "$code"
}
trap finish EXIT
sudo iptables -I "${way_out[@]}"
sudo iptables -I "${to_computer[@]}"
compose up --no-start --no-build
record() {
  # Broadcasts and multicasts stay on the network, so they are left out.
  sudo tcpdump -i "$BRIDGE" -nn -l "ip and src net 172.31.77.0/24 and not dst net 172.31.77.0/24 and not dst host 255.255.255.255 and not multicast"
}
record >"$STANDALONE_OUTBOUND" 2>"$OUT/recorder.log" &
recorder=$!
for _ in $(seq 40); do grep -q 'listening on' "$OUT/recorder.log" && break; sleep 0.25; done
grep -q 'listening on' "$OUT/recorder.log" || { echo "the recorder did not start" >&2; exit 1; }
compose up -d --no-build
"$LAB/configure.sh"
python3 "$HERE/journey.py"
