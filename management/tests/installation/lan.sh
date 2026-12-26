#!/usr/bin/env bash
# Puts this computer into a synthetic LAN as 192.168.77.10. lan.yaml makes the clients computers of the same LAN, with
# addresses of their own that no gateway of Docker replaces.
# Usage: sudo lan.sh
set -euo pipefail
ip link add lan type veth peer name lan-devices
ip address add 192.168.77.10/24 dev lan
ip link set lan up
ip link set lan-devices up
# journey.py puts one client into the default network of Docker. From there it reaches the server, but no other client.
iptables --insert DOCKER-USER --in-interface docker0 --out-interface lan --jump DROP
iptables --insert DOCKER-USER --in-interface lan --out-interface docker0 --jump DROP
