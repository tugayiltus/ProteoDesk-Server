#!/usr/bin/env bash
# Delays what the controller sends, for a session that must take the direct way. Usage: delay.sh on | off
# The target tells the controller to connect before it listens. Any real network is slower than this gap, the one of the
# laboratory is not: a controller that arrives in it is refused and takes the relay.
# Both commands print the measured round trip. "on" fails when there is no delay, "off" when it was gone before.
set -euo pipefail
CONTROLLER=proteodesk-lab-controller-1
DELAY_MS=50
LEAST_MS=45

# The controller itself gets no right to change its network.
traffic() {
  docker run --rm --network "container:$CONTROLLER" --cap-drop ALL --cap-add NET_ADMIN --entrypoint tc \
    proteodesk-lab-client:1.5.5 qdisc "$@" >&2
}
# The least time of five connections to a closed port of the target. Its refusal comes after one round trip.
round_trip() {
  docker exec "$CONTROLLER" bash -c '
    for _ in 1 2 3 4 5; do
      start=$(date +%s%N)
      (exec 3<>/dev/tcp/target/1) 2>/dev/null || true
      echo $((($(date +%s%N) - start) / 1000000))
    done | sort -n | head -1'
}

case "${1:-}" in
  on)
    [ -z "${GITHUB_ACTIONS:-}" ] || sudo modprobe sch_netem
    traffic replace dev eth0 root netem delay "${DELAY_MS}ms"
    measured=$(round_trip)
    echo "round trip $measured ms"
    [ "$measured" -ge "$LEAST_MS" ]
    ;;
  off)
    measured=$(round_trip)
    traffic del dev eth0 root
    after=$(round_trip)
    echo "round trip $measured ms, then $after ms"
    [ "$measured" -ge "$LEAST_MS" ] && [ "$after" -lt "$LEAST_MS" ]
    ;;
  *) echo "usage: delay.sh on | off" >&2; exit 64 ;;
esac
