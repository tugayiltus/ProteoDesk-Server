"""Check disconnect orders, file transfers and alarms of the built client with the changed hbbs and the real service.

Usage: [PICTURES=folder] management.sh python3 logs.py
Run after lab.sh up, build-client.sh, build-hbbs.sh, lab.sh built and configure.sh.
The file window is used with the mouse, so the positions belong to the 1280x800 screen of the laboratory.
"""

import json
import os
import subprocess
import sys
import time
import urllib.error

from admission import CONTROLLER, client_log, close, hbbs, sh, sign_in, start, types, wait
from enroll import Console, check, failures, rustdesk
from strategy import ADDRESS, TARGET, restart, trust_certificate
from window import picture

NETWORK = "proteodesk-lab_lab"
ORDER_SECONDS = 60
SEND, RECEIVE, LOCAL_FILE, REMOTE_FILE = "418 232", "568 232", "100 294", "590 294"
# The target refuses files while nobody is signed in to its desktop, and a container has no logind to say who is.
LOGINCTL = """#!/bin/sh
case "$*" in
  *State*) echo State=active ;;
  *Type*) echo Type=x11 ;;
  show-session*) printf 'State=active\\nSeat=seat0\\nType=x11\\n' ;;
  *) echo "1 0 root seat0 tty7" ;;
esac
"""


def click(*positions: str) -> None:
    for position in positions:
        sh(CONTROLLER, f"xdotool mousemove {position} click 1; sleep 1")


def main() -> int:
    console = Console(os.environ["API_URL"])
    target = rustdesk(TARGET, "--get-id")[1]
    trust_certificate()
    subprocess.run([*TARGET, "sh", "-c", "cat > /usr/bin/loginctl && chmod +x /usr/bin/loginctl"], input=LOGINCTL.encode(), check=True)
    rustdesk(TARGET, "--option", "api-server", ADDRESS)
    token = console.call("POST", "/tokens", {"name": "Lab logs", "scopes": ["enroll", "assign"], "days": 1})["token"]
    for arguments in (["--deploy", "--token", token], ["--assign", "--token", token, "--user_name", "bob"]):
        code, text = rustdesk(TARGET, *arguments)
        check(f"the target runs {arguments[0]}", code == 0, text.splitlines()[-1:])
    # A device proves itself first when its client starts.
    restart()
    time.sleep(20)
    hbbs()
    sign_in(CONTROLLER, "bob")

    def rows(log: str) -> list[dict]:
        return console.call("GET", f"/{log}?device={target}&page_size=100")["items"]

    def record(connection: str) -> dict:
        return next(row for row in rows("connections") if row["id"] == connection)

    def order(connection: str) -> str:
        """Empty when the service took the order, else its reason."""
        try:
            console.call("POST", f"/connections/{connection}/disconnect")
        except urllib.error.HTTPError as error:
            return f"{error.code} {json.load(error)}"
        return ""

    def open_session(kind: str, flag: str) -> str:
        """The connection of a new window."""
        known = {row["id"] for row in rows("connections")}
        start(CONTROLLER, target, flag)
        new: list[dict] = []

        def started() -> bool:
            new[:] = [row for row in rows("connections") if row["id"] not in known and row["state"] == "started"]
            return bool(new)

        check(f"a {kind} session starts", wait(started, 40) and new[0]["connection_type"] == kind, "")
        return new[0]["id"]

    def ended(connection: str) -> bool:
        return wait(lambda: record(connection)["state"] == "ended")

    print("# disconnect", flush=True)
    session = open_session("desktop", "--connect")
    check("the session works", types(CONTROLLER), "")
    asked = time.monotonic()
    refusal = order(session)
    check("the order is taken", refusal == "", refusal)
    check("the target confirms it", wait(lambda: record(session)["disconnect"] == "confirmed", 40), f"{time.monotonic() - asked:.0f} s")
    sh(TARGET, "rm -f /tmp/typed")
    check("the session is over", ended(session) and not types(CONTROLLER, 3), record(session)["state"])
    check("the controller does not connect again", rows("connections")[0]["id"] == session, "")
    refusal = order(session)
    check("an order for an ended session is refused", refusal.startswith("409"), refusal)

    print("# order without an answer", flush=True)
    session = open_session("desktop", "--connect")
    subprocess.run(["docker", "network", "disconnect", NETWORK, os.environ["LAB_PROXY"]], check=True)
    try:
        refusal = order(session)
        check("the order is taken while the target is out of reach", refusal == "", refusal)
        time.sleep(ORDER_SECONDS + 5)
    finally:
        subprocess.run(["docker", "network", "connect", "--alias", "api", NETWORK, os.environ["LAB_PROXY"]], check=True)
    check("the order expires", record(session)["disconnect"] == "expired", record(session)["disconnect"])
    time.sleep(30)
    check("the old order is not carried out later", types(CONTROLLER) and record(session)["state"] == "started", record(session)["state"])
    close(CONTROLLER)
    ended(session)

    print("# files", flush=True)
    sh(TARGET, "rm -rf /root/*; echo target > /root/from-target.txt")
    sh(CONTROLLER, "rm -rf /root/*; echo controller > /root/from-controller.txt")
    session = open_session("file_transfer", "--file-transfer")
    time.sleep(5)
    click(LOCAL_FILE, SEND)
    check("a file reaches the target", wait(lambda: sh(TARGET, "cat /root/from-controller.txt") == "controller"), "")
    # The list of the target now starts with the file that was sent.
    sh(TARGET, "mv /root/from-controller.txt /tmp/")
    picture("files-sent")
    click("934 180", REMOTE_FILE, RECEIVE)
    check("a file reaches the controller", wait(lambda: sh(CONTROLLER, "cat /root/from-target.txt") == "target"), "")
    check("both are in the log", wait(lambda: len(rows("files")) == 2), "")
    seen = {row["direction"]: (row["user"], row["files"], row["path"], row["connection"] == session) for row in rows("files")}
    print("note", seen)
    check("one for each direction", set(seen) == {"to_device", "from_device"}, sorted(seen))

    print("# interrupted transfer", flush=True)
    sh(CONTROLLER, "rm -f /root/*; head -c 3000000000 /dev/zero > /root/big.bin")
    picture("large-before")
    click("448 180")
    picture("large-listed")
    click(LOCAL_FILE)
    picture("large-selected")
    click(SEND)
    picture("large-sent")
    logged = wait(lambda: len(rows("files")) == 3)
    picture("large-waited")
    check("the large file is in the log", logged, client_log(CONTROLLER)[-1500:] if not logged else "")
    refusal = order(session)
    check("the order is taken during the transfer", refusal == "", refusal)
    check("the target confirms it", wait(lambda: record(session)["disconnect"] == "confirmed", 40), record(session)["disconnect"])
    left = sh(TARGET, "ls -s --block-size=1 /root")
    check("the file did not arrive", "big.bin\n" not in left + "\n", left.replace("\n", " | "))
    check("the log shows the end of its connection", ended(session) and all(row["session_ended_at"] for row in rows("files")), "")
    sh(TARGET, "rm -rf /root/big*")
    sh(CONTROLLER, "rm -rf /root/big*")

    print("# alarms", flush=True)
    rustdesk(TARGET, "--option", "whitelist", "192.0.2.1")
    for _ in range(2):
        start(CONTROLLER, target)
        time.sleep(8)
    close(CONTROLLER)
    rustdesk(TARGET, "--option", "whitelist", "")
    alarms = [(row["kind"], row["count"], row["address"]) for row in rows("alarms")]
    check("a refused address is one alarm that counts", len(alarms) == 1 and alarms[0][0] == "address_not_allowed" and alarms[0][1] >= 2, alarms)

    sign_in(CONTROLLER, None)
    hbbs(url="")
    print("failed:", failures or "none")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
