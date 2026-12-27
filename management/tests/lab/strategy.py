"""Check that the built client on the target fetches, applies and reports strategies, and that a stock client never asks.

Usage: management.sh python3 strategy.py
Run after lab.sh up, build-client.sh, lab.sh built and configure.sh.
"""

import os
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

from enroll import Console, check, failures, run_client

LAB = Path(__file__).parent
FILES = ["docker", "compose", "-f", str(LAB / "compose.yaml"), "-f", str(LAB / "built.yaml")]
TARGET, CONTROLLER = ([*FILES, "exec", "-T", service] for service in ("target", "controller"))
ADDRESS = "https://api:21115"
ROOT_CERTIFICATE = "/data/caddy/pki/authorities/local/root.crt"
PATIENCE = 90
# The target refuses files while nobody is signed in to its desktop, and a container has no logind to say who is.
LOGINCTL = """#!/bin/sh
case "$*" in
  *State*) echo State=active ;;
  *Type*) echo Type=x11 ;;
  show-session*) printf 'State=active\\nSeat=seat0\\nType=x11\\n' ;;
  *) echo "1 0 root seat0 tty7" ;;
esac
"""


def option(name: str) -> str:
    """The value that the target has now. The command prints nothing for an option that is not set."""
    lines = run_client(TARGET, "--option", name)[1].splitlines()
    return lines[-1] if lines else ""


def wait(condition: Callable[[], bool]) -> bool:
    end = time.monotonic() + PATIENCE
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(2)
    return False


def server_log() -> str:
    command = "cat /root/.local/share/logs/*Desk/server/*.log"
    return subprocess.run([*TARGET, "sh", "-c", command], check=True, capture_output=True, text=True).stdout


def restart() -> None:
    subprocess.run([*FILES, "restart", "target"], check=True, capture_output=True)


def trust_certificate() -> None:
    root = subprocess.run(["docker", "exec", os.environ["LAB_PROXY"], "cat", ROOT_CERTIFICATE], check=True, capture_output=True).stdout
    install = "cat > /usr/local/share/ca-certificates/lab.crt && update-ca-certificates"
    subprocess.run([*TARGET, "sh", "-c", install], input=root, check=True, capture_output=True)


def prepare() -> None:
    """What the built client on the target needs to prove itself and to take files."""
    trust_certificate()
    subprocess.run([*TARGET, "sh", "-c", "cat > /usr/bin/loginctl && chmod +x /usr/bin/loginctl"], input=LOGINCTL.encode(), check=True)
    run_client(TARGET, "--option", "api-server", ADDRESS)


def distrust_certificate() -> None:
    subprocess.run([*TARGET, "sh", "-c", "rm /usr/local/share/ca-certificates/lab.crt && update-ca-certificates"], check=True, capture_output=True)


def main() -> int:
    console = Console(os.environ["API_URL"])
    token = console.call("POST", "/tokens", {"name": "Lab strategy", "scopes": ["enroll"], "days": 1})["token"]
    group = console.call("POST", "/device-groups", {"name": "Strategy lab"})["id"]
    trust_certificate()
    run_client(TARGET, "--option", "api-server", ADDRESS)
    ids = {}
    for name, machine in (("target", TARGET), ("controller", CONTROLLER)):
        code, text = run_client(machine, "--deploy", "--token", token)
        check(f"the {name} enrolls", code == 0 and "Device deployed" in text, (code, text))
        ids[name] = console.devices()[run_client(machine, "--get-id")[1]]["id"]
        console.call("PATCH", f"/devices/{ids[name]}", {"device_group_id": group})

    def delivery(name: str = "target") -> dict:
        return console.call("GET", f"/devices/{ids[name]}/strategy")

    def applied(revision: int) -> bool:
        shown = delivery()
        return shown["current"] and (shown["delivery"] or {}).get("applied_revision") == revision

    created = console.call("POST", "/strategies", {"name": "Lab", "options": {"enable-audio": "N", "access-mode": "view"}})
    strategy = f"/strategies/{created['id']}"
    refusal = f"{ADDRESS}/api/heartbeat failed"
    distrust_certificate()
    known = server_log().count(refusal)
    # A client that still runs with the certificate would fetch the strategy at once, so it is assigned while none runs.
    subprocess.run([*FILES, "stop", "target"], check=True, capture_output=True)
    console.call("PUT", f"/device-groups/{group}/strategy", {"strategy_id": created["id"]})
    subprocess.run([*FILES, "start", "target"], check=True, capture_output=True)
    check("the client refuses a certificate that it does not trust", wait(lambda: server_log().count(refusal) > known), "warning in the log")
    check("no strategy is delivered then", delivery()["delivery"] is None and option("enable-audio") == "", delivery())
    trust_certificate()
    restart()
    check("the first strategy is applied after a start", wait(lambda: applied(1)), delivery())
    check("nothing was rejected", (delivery()["delivery"] or {}).get("rejected") == [], "rejected")
    values = option("enable-audio"), option("access-mode")
    check("the client has the options", values == ("N", "view"), values)

    console.call("PUT", strategy, {"name": "Lab", "options": {"enable-camera": "N"}})
    check("a change arrives without a restart", wait(lambda: applied(2)), delivery())
    values = option("enable-audio"), option("access-mode"), option("enable-camera")
    check("options that are no longer set are the default again", values == ("", "", "N"), values)

    console.call("POST", f"{strategy}/rollback", {"revision": 1})
    check("a rollback arrives", wait(lambda: applied(3)), delivery())
    values = option("enable-audio"), option("access-mode"), option("enable-camera")
    check("the client has the options of the first revision", values == ("N", "view", ""), values)

    restart()
    check("the options stay after a restart", wait(lambda: option("enable-audio") == "N"), option("enable-audio"))
    console.call("PUT", f"/device-groups/{group}/strategy", {"strategy_id": None})
    check("without a strategy the device asks once more", wait(lambda: applied(4)), delivery())
    values = option("enable-audio"), option("access-mode")
    check("without a strategy the options are the default", values == ("", ""), values)
    check("the stock client never asked", delivery("controller")["delivery"] is None, delivery("controller"))
    print("failed:", ", ".join(failures) if failures else "none")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
