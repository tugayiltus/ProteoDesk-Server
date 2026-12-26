"""Check allowed and refused connections of stock clients with the changed hbbs and the real management service.

Usage: management.sh python3 admission.py [case ...]   Run after lab.sh up, configure.sh and build-hbbs.sh.
A session counts only when text typed in the controller window creates a file on the target.
A refusal counts only when the target reports no new login and the client shows the reason.
"""

import base64
import json
import os
import re
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

from enroll import Console, check, failures, rustdesk

LAB = Path(__file__).parent
STOCK = ["docker", "compose", "-f", str(LAB / "compose.yaml")]
FILES = [*STOCK, "-f", str(LAB / "hbbs.yaml")]
SEED = json.loads((LAB / "../../contracts/fixtures/seed.json").read_text())
PASSWORD = "lab-Synthetic-1"
SECOND = "proteodesk-lab-second"
SETTINGS = "/root/.config/rustdesk/RustDesk_local.toml"
# By container name: "compose exec" may pick a second container of the service while a check runs one.
TARGET, CONTROLLER = (["docker", "exec", f"proteodesk-lab-{service}-1"] for service in ("target", "controller"))
OTHER = ["docker", "exec", SECOND]


def sh(machine: list[str], command: str) -> str:
    return subprocess.run([*machine, "sh", "-c", command], capture_output=True, text=True, timeout=60, check=False).stdout.strip()


def registrations() -> int:
    return int(sh(TARGET, "cat /root/.local/share/logs/RustDesk/server/*.log | grep -c 'request_pk received'") or 0)


def hbbs(relay: str = "N", url: str = "http://api:21114/internal/v1/admission", files: list[str] = FILES) -> None:
    environment = os.environ | {"LAB_ALWAYS_USE_RELAY": relay}
    if url:
        environment |= {"PROTEODESK_ADMISSION_URL": url, "PROTEODESK_ADMISSION_SECRET": os.environ["PROTEODESK_SERVICE_SECRET"]}
    asked = registrations()
    subprocess.run([*files, "up", "-d", "--no-build", "--no-deps", "--force-recreate", "hbbs"], env=environment, check=True, capture_output=True)
    # hbbs asks for the key at the first heartbeat and knows the address after the next one, at most 15 seconds later.
    if not wait(lambda: registrations() > asked, 60):
        raise SystemExit("the target did not register with the new hbbs")
    time.sleep(16)


def sign_in(machine: list[str], name: str | None) -> None:
    """Store the session where the client keeps it after signing in. The window itself is not used."""
    close(machine)
    token = ""
    if name:
        uuid = base64.b64encode(sh(machine, "cat /etc/machine-id").encode()).decode()
        body = {"username": name, "password": SEED["users"][name]["password"], "id": rustdesk(machine, "--get-id")[1], "uuid": uuid}
        request = urllib.request.Request(f"{os.environ['API_URL']}/api/login", json.dumps(body).encode(), {"Content-Type": "application/json"})
        with urllib.request.urlopen(request) as reply:
            token = json.load(reply)["access_token"]
    sh(machine, f"touch {SETTINGS}; sed -i '/^access_token/d' {SETTINGS}; grep -q '^.options.' {SETTINGS} || echo '[options]' >> {SETTINGS}")
    if token:
        sh(machine, f"sed -i \"/^.options./a access_token = '{token}'\" {SETTINGS}")


def close(machine: list[str]) -> None:
    sh(machine, "pkill -f 'rustdesk --[cf]'; sleep 1; rm -f /root/.local/share/logs/RustDesk/flutter_ffi/*")


def start(machine: list[str], target: str, kind: str = "--connect") -> None:
    close(machine)
    sh(TARGET, "rm -f /tmp/typed")
    subprocess.run([*machine, "sh", "-c", f"nohup rustdesk {kind} {target} --password {PASSWORD} >/tmp/connect.log 2>&1 &"], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def client_log(machine: list[str]) -> str:
    return sh(machine, "cat /root/.local/share/logs/RustDesk/flutter_ffi/*.log")


def types(machine: list[str], tries: int = 5) -> bool:
    # The pointer moves before the click, see type_marker in cases.sh.
    for _ in range(tries):
        sh(
            machine,
            'w=$(xdotool search --onlyvisible --name "Remote Desktop" | head -1); [ -n "$w" ] && xdotool windowactivate $w mousemove 200 230 sleep 0.1 mousemove 250 200 click 1'
            ' && sleep 0.5 && xdotool type --delay 80 "echo ok > /tmp/typed" && xdotool key Return',
        )
        time.sleep(1.5)
        if sh(TARGET, "cat /tmp/typed") == "ok":
            return True
    return False


def logins() -> int:
    """The target starts its video service only after a successful login."""
    return int(sh(TARGET, "cat /root/.local/share/logs/RustDesk/server/*.log | grep -c 'initial quality'") or 0)


def reason(machine: list[str]) -> str:
    lines = [line for line in client_log(machine).splitlines() if re.search("Connection closed|Failed to|No permission|error", line)]
    return re.sub(r".*?\] ", "", lines[-1])[:160] if lines else ""


def path(machine: list[str]) -> str:
    found = re.findall(r"((?:TCP punch|Relay|UDP|IPv6|WebRTC|Local)[A-Za-z ]*) secure_connection ok", client_log(machine))
    return found[-1] if found else "none"


def relayed() -> int:
    """hbbr reports a pair when both sides of a relayed session have arrived."""
    log = subprocess.run(["docker", "logs", "proteodesk-lab-hbbr-1"], check=True, capture_output=True, text=True)
    return (log.stdout + log.stderr).count("got paired")


def wait(condition, seconds: int = 20) -> bool:
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(1)
    return False


def main() -> int:
    console = Console(os.environ["API_URL"])
    network, proxy = "proteodesk-lab_lab", os.environ["LAB_PROXY"]
    target = rustdesk(TARGET, "--get-id")[1]
    token = console.call("POST", "/tokens", {"name": "Lab admission", "scopes": ["enroll", "assign"], "days": 1})["token"]

    def newest() -> dict:
        return console.call("GET", "/connections?page_size=1")["items"][0]

    def total() -> int:
        return console.call("GET", "/connections?page_size=1")["total"]

    def allowed(step: str, machine: list[str], expected_path: str) -> None:
        before, pairs = total(), relayed()
        start(machine, target)
        time.sleep(5)
        check(f"{step}: a session works", types(machine), path(machine))
        if expected_path == "Relay":
            check(f"{step}: path", relayed() == pairs + 1, "one new pair in hbbr")
        else:
            check(f"{step}: path", expected_path in path(machine) and relayed() == pairs, path(machine))
        close(machine)
        ended = wait(lambda: newest()["state"] == "ended")
        record = newest()
        check(f"{step}: one record with start and end", ended and total() == before + 1 and bool(record["started_at"]), {k: record[k] for k in ("user", "allowed", "reason", "state", "transport", "attempts")} | {"in time": ended, "new records": total() - before})

    def tries() -> dict[str, int]:
        return {row["id"]: row["attempts"] for row in console.call("GET", "/connections?page_size=100")["items"]}

    def refused(step: str, machine: list[str], why: str) -> None:
        before, known = (logins(), relayed()), tries()
        start(machine, target)
        # Without this message the client may not have asked yet, and nothing would have been refused.
        told = wait(lambda: "Connection closed" in client_log(machine), 40)
        time.sleep(5)
        check(f"{step}: the client is told", told, reason(machine))
        check(f"{step}: no login on the target and no relay pair", (logins(), relayed()) == before, "")
        close(machine)
        if why:
            # The service counts a repeated request in the record of the first one, which need not be the newest.
            counted = [row for row in console.call("GET", "/connections?page_size=100")["items"] if row["attempts"] > known.get(row["id"], 0)]
            found = [(row["allowed"], row["reason"]) for row in counted]
            check(f"{step}: reason in the log", found == [(False, why)], found)

    def case_baseline() -> None:
        """The stock hbbs and the changed one without admission, for a client that is signed in and one that is not."""
        for server, files in (("stock hbbs", STOCK), ("without admission", FILES)):
            hbbs(url="", files=files)
            for name in (None, "bob"):
                sign_in(CONTROLLER, name)
                start(CONTROLLER, target)
                time.sleep(5)
                print(f"note {server},", "signed in" if name else "signed out", "| session:", types(CONTROLLER, 3), "|", path(CONTROLLER), "|", reason(CONTROLLER), flush=True)

    def case_owner() -> None:
        sign_in(CONTROLLER, "bob")
        hbbs()
        allowed("owner, direct", CONTROLLER, "TCP punch")
        hbbs(relay="Y")
        allowed("owner, relay", CONTROLLER, "Relay")

    def case_refused() -> None:
        for relay in "NY":
            hbbs(relay=relay)
            label = "relay" if relay == "Y" else "direct"
            sign_in(CONTROLLER, None)
            refused(f"signed out, {label}", CONTROLLER, "signed_out")
            sign_in(CONTROLLER, "carol")
            refused(f"no grant, {label}", CONTROLLER, "no_grant")

    def case_role() -> None:
        hbbs()
        people = console.call("POST", "/user-groups", {"name": "Lab operators"})["id"]
        alice = next(u["id"] for u in console.call("GET", "/users?page_size=100")["items"] if u["username"] == "alice")
        console.call("PUT", f"/user-groups/{people}/members/{alice}")
        console.call("PUT", f"/device-groups/{group}/user-groups/{people}")
        sign_in(CONTROLLER, "alice")
        refused("grant without a role", CONTROLLER, "no_grant")
        role = console.call("POST", "/control-roles", {"name": "Watch only", "forbidden": ["keyboard", "file"]})["id"]
        console.call("PUT", f"/device-groups/{group}/user-groups/{people}/control-role", {"control_role_id": role})
        before = logins()
        start(CONTROLLER, target)
        time.sleep(6)
        check("role without keyboard: typing has no effect", not types(CONTROLLER, 3), path(CONTROLLER))
        check("role without keyboard: the session itself is open", logins() == before + 1 and newest()["state"] == "started", newest()["reason"])
        start(CONTROLLER, target, "--file-transfer")
        time.sleep(8)
        check("role without file transfer: refused by the server", newest()["reason"] == "role_forbids" and newest()["connection_type"] == "file_transfer", reason(CONTROLLER))
        # A refused client keeps trying, and would open a session of its own as soon as the role allows it.
        close(CONTROLLER)
        console.call("PATCH", f"/control-roles/{role}", {"name": "Watch only", "forbidden": []})
        allowed("role without restrictions", CONTROLLER, "TCP punch")
        start(CONTROLLER, target, "--file-transfer")
        check("role without restrictions: file transfer opens", wait(lambda: newest()["connection_type"] == "file_transfer" and newest()["state"] == "started"), (newest()["connection_type"], newest()["state"], reason(CONTROLLER)))
        close(CONTROLLER)

    def case_device() -> None:
        """The device itself refuses a file transfer that the server let through with the restriction."""
        subprocess.run([*FILES, "--profile", "lenient", "up", "-d", "--no-build", "--no-deps", "lenient"], check=True, capture_output=True)
        try:
            hbbs(url="http://lenient:8000/")
            sign_in(CONTROLLER, "bob")
            before = logins()
            start(CONTROLLER, target, "--file-transfer")
            time.sleep(8)
            # The refusal itself, "No permission of file transfer", is only in the window of the client.
            told = "Change permission File -> false" in client_log(CONTROLLER)
            check("the device refuses the file transfer", told and logins() == before, "File -> false, no login")
            start(CONTROLLER, target)
            time.sleep(5)
            check("the same grant allows the desktop session", types(CONTROLLER), path(CONTROLLER))
            close(CONTROLLER)
        finally:
            subprocess.run([*FILES, "--profile", "lenient", "rm", "-sf", "lenient"], check=True, capture_output=True)

    def case_together() -> None:
        """An open session goes on while another person is refused, and the refusal changes nothing."""
        hbbs()
        subprocess.run([*FILES, "run", "-d", "--rm", "--no-deps", "--name", SECOND, "controller"], check=True, capture_output=True)
        try:
            key = rustdesk(CONTROLLER, "--option", "key")[1].splitlines()[-1]
            sh(OTHER, "until rustdesk --option api-server http://api:21114 && [ -n \"$(rustdesk --get-id)\" ]; do sleep 1; done")
            # The new client can drop an option while it starts, and with another key it never asks hbbs for a decision.
            for name, value in (("custom-rendezvous-server", "hbbs"), ("key", key)):
                sh(OTHER, f"for i in $(seq 20); do rustdesk --option {name} '{value}'; sleep 1; rustdesk --option {name} | grep -qxF '{value}' && break; done")
            sign_in(CONTROLLER, "bob")
            sign_in(OTHER, "carol")
            check("together: the other person has the key of the server", rustdesk(OTHER, "--option", "key")[1].splitlines()[-1:] == [key], "")
            start(CONTROLLER, target)
            time.sleep(5)
            check("together: the owner has a session", types(CONTROLLER), path(CONTROLLER))
            refused("together: the other person", OTHER, "no_grant")
            sh(TARGET, "rm -f /tmp/typed")
            check("together: the session of the owner still works", types(CONTROLLER), path(CONTROLLER))
            close(CONTROLLER)
        finally:
            subprocess.run(["docker", "rm", "-f", SECOND], check=True, capture_output=True)

    def case_outage() -> None:
        hbbs()
        sign_in(CONTROLLER, "bob")
        subprocess.run(["docker", "network", "disconnect", network, proxy], check=True)
        try:
            refused("management service away", CONTROLLER, "")
        finally:
            subprocess.run(["docker", "network", "connect", "--alias", "api", network, proxy], check=True)
        allowed("management service back", CONTROLLER, "TCP punch")

    subprocess.run([*FILES, "up", "-d", "--no-build", "--no-deps", "hbbr"], check=True, capture_output=True)
    group = console.call("POST", "/device-groups", {"name": "Lab admission"})["id"]
    for arguments in (["--deploy", "--token", token], ["--assign", "--token", token, "--user_name", "bob", "--device_group_name", "Lab admission"]):
        code, text = rustdesk(TARGET, *arguments)
        check(f"the target runs {arguments[0]}", code == 0, text.splitlines()[-1:])
    cases = {name.removeprefix("case_"): case for name, case in locals().items() if name.startswith("case_")}
    for name in sys.argv[1:] or cases:
        print(f"# {name}", flush=True)
        cases[name]()
    sign_in(CONTROLLER, None)
    hbbs(url="")
    print("failed:", failures or "none")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
