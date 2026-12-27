#!/bin/bash
set -euo pipefail
# Each container needs its own machine ID: the client derives its UUID from it.
[ -s /etc/machine-id ] || dbus-uuidgen > /etc/machine-id
mkdir -p /run/dbus /run/user/0
chmod 700 /run/user/0
rm -f /run/dbus/pid /tmp/.X1-lock
dbus-daemon --system --fork
Xvfb :1 -screen 0 1280x800x24 -nolisten tcp &
until xdotool getdisplaygeometry >/dev/null 2>&1; do sleep 0.2; done
openbox &
xterm -geometry 80x24+40+40 -title "lab-$(hostname)" &
# admission.py stops the client this way, as a user stops its service. The machine stays.
[ ! -e /etc/lab-client-stopped ] || exec sleep infinity
exec lab-client --server
