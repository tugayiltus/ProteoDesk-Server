"""Check allowed and refused connections with the changed hbbs and the real management service.

Usage: management.sh python3 admission.py [case ...]   Run after lab.sh up, configure.sh and build-hbbs.sh.
The controller is a stock client. The target is one too, or a client of ProteoDesk after lab.sh built.
A session counts only when text typed in the controller window creates a file on the target.
A refusal counts only when the target reports no new login and the client shows the reason.
"""

import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

from enroll import Console, check, failures, run_client
from strategy import PATIENCE, option, prepare, restart

LAB = Path(__file__).parent
STOCK = ["docker", "compose", "-f", str(LAB / "compose.yaml")]
FILES = [*STOCK, "-f", str(LAB / "hbbs.yaml")]
SEED = json.loads((LAB / "../../contracts/fixtures/seed.json").read_text())
PASSWORD = "lab-Synthetic-1"
SECOND = "proteodesk-lab-second"
SETTINGS = "/root/.config/rustdesk/RustDesk_local.toml"
PREVIOUS, CURRENT = "/usr/local/bin/rustdesk", "/usr/local/bin/proteodesk"
PREVIOUS_IDENTITY, CURRENT_IDENTITY = "/root/.config/rustdesk/RustDesk.toml", "/root/.config/proteodesk/ProteoDesk.toml"
# By container name: "compose exec" may pick a second container of the service while a check runs one.
TARGET, CONTROLLER = (["docker", "exec", f"proteodesk-lab-{service}-1"] for service in ("target", "controller"))
OTHER = ["docker", "exec", SECOND]


def sh(machine: list[str], command: str) -> str:
    return subprocess.run([*machine, "sh", "-c", command], capture_output=True, text=True, timeout=60, check=False).stdout.strip()


def registrations() -> int:
    return int(sh(TARGET, "cat /root/.local/share/logs/*Desk/server/*.log | grep -c 'request_pk received'") or 0)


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
        body = {"username": name, "password": SEED["users"][name]["password"], "id": run_client(machine, "--get-id")[1], "uuid": uuid}
        request = urllib.request.Request(f"{os.environ['API_URL']}/api/login", json.dumps(body).encode(), {"Content-Type": "application/json"})
        with urllib.request.urlopen(request) as reply:
            token = json.load(reply)["access_token"]
    sh(machine, f"touch {SETTINGS}; sed -i '/^access_token/d' {SETTINGS}; grep -q '^.options.' {SETTINGS} || echo '[options]' >> {SETTINGS}")
    if token:
        sh(machine, f"sed -i \"/^.options./a access_token = '{token}'\" {SETTINGS}")


def close(machine: list[str]) -> None:
    """Ends the session and moves its log away. lab.sh logs keeps all of them."""
    sh(
        machine,
        "pkill -f 'rustdesk --[cf]'; sleep 1; cd /root/.local/share/logs/RustDesk; kept=../sessions/$(date +%H%M%S.%N)"
        '; [ -z "$(ls flutter_ffi)" ] || { mkdir -p "$kept" && mv flutter_ffi/* "$kept/"; }',
    )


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


def key(identity: str) -> str:
    """The start of the hash of the key pair in a settings file of the target. The key itself is never printed."""
    pair = tomllib.loads(sh(TARGET, f"cat {identity}")).get("key_pair")
    return hashlib.sha256(json.dumps(pair).encode()).hexdigest()[:12] if pair and pair[0] else ""


def running() -> str:
    """The program of the client that runs on the target, when it is a built one."""
    return sh(TARGET, "readlink /proc/$(pgrep -f '^/usr/local/bin/[a-z]+ --server' | head -1)/exe")


def logins() -> int:
    """The target starts its video service only after a successful login."""
    return int(sh(TARGET, "cat /root/.local/share/logs/*Desk/server/*.log | grep -c 'initial quality'") or 0)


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


def delay(step: str, state: str) -> None:
    """Switches the delay of the controller, see delay.sh. The measured round trip shows that it was active."""
    done = subprocess.run([str(LAB / "delay.sh"), state], stdout=subprocess.PIPE, text=True)
    check(f"{step}: the delay of the controller is {state}", done.returncode == 0, done.stdout.strip())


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
    target = run_client(TARGET, "--get-id")[1]
    token = console.call("POST", "/tokens", {"name": "Lab admission", "scopes": ["enroll", "assign"], "days": 1})["token"]

    def newest() -> dict:
        return console.call("GET", "/connections?page_size=1")["items"][0]

    def total() -> int:
        return console.call("GET", "/connections?page_size=1")["total"]

    def allowed(step: str, machine: list[str], expected_path: str) -> None:
        before, pairs, known = total(), relayed(), logins()
        direct = expected_path != "Relay"
        if direct:
            delay(step, "on")
        start(machine, target)
        time.sleep(5)
        # A refusal is proven by the same count, so it has to grow here.
        check(f"{step}: a session works", types(machine) and logins() > known, path(machine))
        if expected_path == "Relay":
            check(f"{step}: path", relayed() == pairs + 1, "one new pair in hbbr")
        else:
            check(f"{step}: path", expected_path in path(machine) and relayed() == pairs, path(machine))
        close(machine)
        if direct:
            delay(step, "off")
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
            key = run_client(CONTROLLER, "--option", "key")[1].splitlines()[-1]
            sh(OTHER, "until rustdesk --option api-server http://api:21114 && [ -n \"$(rustdesk --get-id)\" ]; do sleep 1; done")
            # The new client can drop an option while it starts, and with another key it never asks hbbs for a decision.
            for name, value in (("custom-rendezvous-server", "hbbs"), ("key", key)):
                sh(OTHER, f"for i in $(seq 20); do rustdesk --option {name} '{value}'; sleep 1; rustdesk --option {name} | grep -qxF '{value}' && break; done")
            sign_in(CONTROLLER, "bob")
            sign_in(OTHER, "carol")
            check("together: the other person has the key of the server", run_client(OTHER, "--option", "key")[1].splitlines()[-1:] == [key], "")
            start(CONTROLLER, target)
            time.sleep(5)
            check("together: the owner has a session", types(CONTROLLER), path(CONTROLLER))
            refused("together: the other person", OTHER, "no_grant")
            sh(TARGET, "rm -f /tmp/typed")
            check("together: the session of the owner still works", types(CONTROLLER), path(CONTROLLER))
            sign_in(OTHER, "bob")
            start(OTHER, target)
            time.sleep(5)
            check("together: a second session at the same time works", types(OTHER), path(OTHER))
            sh(TARGET, "rm -f /tmp/typed")
            check("together: the first session works beside it", types(CONTROLLER), path(CONTROLLER))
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

    def case_password() -> None:
        """The service allows the connection, and the device itself refuses the wrong password."""
        hbbs()
        sign_in(CONTROLLER, "bob")
        done = subprocess.run([LAB / "cases.sh", "wrong-password"], capture_output=True, text=True, check=False)
        check("wrong password: refused by the device", done.returncode == 0 and newest()["allowed"], done.stdout.strip())
        close(CONTROLLER)

    def case_disabled() -> None:
        hbbs()
        sign_in(CONTROLLER, "bob")
        bob = next(user["id"] for user in console.call("GET", "/users?page_size=100")["items"] if user["username"] == "bob")
        start(CONTROLLER, target)
        time.sleep(5)
        check("the account has a session", types(CONTROLLER), path(CONTROLLER))
        console.call("PATCH", f"/users/{bob}", {"disabled": True})
        sh(TARGET, "rm -f /tmp/typed")
        print("note the open session goes on after its account was disabled:", types(CONTROLLER), flush=True)
        for relay in "NY":
            hbbs(relay=relay)
            refused(f"disabled account, {'relay' if relay == 'Y' else 'direct'}", CONTROLLER, "signed_out")
        console.call("PATCH", f"/users/{bob}", {"disabled": False})
        refused("enabled again, old sign-in", CONTROLLER, "signed_out")
        sign_in(CONTROLLER, "bob")
        allowed("enabled again, new sign-in", CONTROLLER, "Relay")

    def case_reconnect() -> None:
        """The window stays open while the client on the target restarts."""
        hbbs()
        sign_in(CONTROLLER, "bob")
        start(CONTROLLER, target)
        time.sleep(5)
        check("reconnect: the session works", types(CONTROLLER), path(CONTROLLER))
        sh(TARGET, "rm -f /tmp/typed")
        restart()
        check("reconnect: the same window has a session again", wait(lambda: types(CONTROLLER, 1), PATIENCE), reason(CONTROLLER))
        close(CONTROLLER)

    def answer(path: str, body: object = None) -> str:
        """Empty when the service took the order, else its refusal."""
        try:
            console.call("POST", path, body)
        except urllib.error.HTTPError as error:
            return f"{error.code} {json.load(error)['error']}"
        return ""

    def open_session() -> str:
        before = total()
        sign_in(CONTROLLER, "bob")
        start(CONTROLLER, target)
        check("a session starts", wait(lambda: total() == before + 1 and newest()["state"] == "started", 40) and types(CONTROLLER), path(CONTROLLER))
        sh(TARGET, "rm -f /tmp/typed")
        return newest()["id"]

    def case_unmanaged() -> None:
        """The service refuses what a client without a device proof cannot carry out."""
        hbbs()
        session = open_session()
        told = answer(f"/connections/{session}/disconnect")
        check("unmanaged: the end of a session cannot be ordered", told == "409 Not supported by this client", told)
        check("unmanaged: the session goes on", types(CONTROLLER) and newest()["state"] == "started", newest()["state"])
        close(CONTROLLER)
        told = answer(f"/devices/{device}/ids", {"id": "lab_unmanaged"})
        check("unmanaged: the ID cannot be changed", told == "409 Only a verified and enabled device can change its ID", told)

    def case_managed() -> None:
        """A client with a device proof ends a session and changes its ID on order."""
        nonlocal target
        hbbs()
        session = open_session()
        told = answer(f"/connections/{session}/disconnect")
        check("managed: the order to end the session is taken", told == "", told)
        ended = wait(lambda: newest()["id"] == session and newest()["disconnect"] == "confirmed" and newest()["state"] == "ended", 40)
        check("managed: the target ends the session", ended and not types(CONTROLLER, 3), (newest()["disconnect"], newest()["state"]))
        close(CONTROLLER)
        new = f"lab_{int(time.time())}"
        told = answer(f"/devices/{device}/ids", {"id": new})
        moved = wait(lambda: console.devices().get(new, {}).get("id") == device and run_client(TARGET, "--get-id")[1].endswith(new), PATIENCE)
        check("managed: the target changes its ID", moved, (told, new))
        target = run_client(TARGET, "--get-id")[1]
        # The device first registers its new ID by itself, and only later answers a new hbbs.
        time.sleep(16)
        hbbs(relay="Y")
        allowed("managed: the new ID, relay", CONTROLLER, "Relay")

    def case_upgrade() -> None:
        """A user replaces the previous client, which has the names of RustDesk, with the client of build-client.sh.

        The previous one comes from lab.sh built client-previous. The new one takes over nothing by itself, so the user
        stops it and runs its command for that.
        """
        hbbs()
        kept = ("id", "rustdesk_id", "owner", "device_group", "enrolled", "verified")
        strategy = console.call("POST", "/strategies", {"name": "Upgrade lab", "options": {"enable-audio": "N"}})["id"]
        console.call("PUT", f"/device-groups/{group}/strategy", {"strategy_id": strategy})

        def applied(revision: int) -> bool:
            shown = console.call("GET", f"/devices/{device}/strategy")
            return shown["current"] and (shown["delivery"] or {}).get("applied_revision") == revision

        check("upgrade: the previous client applies a strategy", wait(lambda: applied(1), PATIENCE) and option("enable-audio") == "N", option("enable-audio"))
        before, old = console.devices()[target], key(PREVIOUS_IDENTITY)
        check("upgrade: the previous client runs and has a key", running() == PREVIOUS and old != "", (running(), old))

        subprocess.run(["docker", "cp", str(LAB / "target/client/proteodesk"), f"{TARGET[-1]}:{CURRENT}"], check=True, capture_output=True)
        sh(TARGET, f"echo {CURRENT} > /etc/lab-client")
        restart()
        # --get-id answers without the server process, so it does not show that the client is up.
        started = wait(lambda: running() == CURRENT, PATIENCE)
        check("upgrade: the new client runs", started, (running(), (LAB / "target/client/commit").read_text().strip()))
        # The ID comes from the network card, so it can be the same. The key and the settings tell the two apart.
        own, server, audio = key(CURRENT_IDENTITY), option("custom-rendezvous-server"), option("enable-audio")
        check("upgrade: without the command it has settings of its own", own != old and server == "" and audio == "", (own or "no key yet", server, audio))
        check("upgrade: the earlier settings stay as they were", key(PREVIOUS_IDENTITY) == old, "")

        command = "--take-over-settings"
        code, text = run_client(TARGET, command, "--replace")
        check("upgrade: the command refuses while the new client runs", code == 1 and "Close ProteoDesk" in text, (code, text))
        sh(TARGET, "touch /etc/lab-client-stopped")
        restart()
        code, text = run_client(TARGET, command)
        check("upgrade: the command does not replace settings unasked", code == 1 and "With --replace" in text, (code, text))
        code, text = run_client(TARGET, command, "--replace")
        check("upgrade: the command takes over the settings", code == 0 and "ProteoDesk has taken over the identity and the settings of RustDesk" in text, (code, text))
        # The command warns that only one of the two may run from now on.
        sh(TARGET, f"rm {PREVIOUS} /etc/lab-client-stopped")
        restart()
        started = wait(lambda: running() == CURRENT, PATIENCE)
        same = wait(lambda: run_client(TARGET, "--get-id")[1].endswith(target), PATIENCE)
        check("upgrade: the ID is the same", same, (target, run_client(TARGET, "--get-id")[1]))
        check("upgrade: the key is the same", started and key(CURRENT_IDENTITY) == old, (old, key(CURRENT_IDENTITY)))
        check("upgrade: the new client keeps the strategy", wait(lambda: option("enable-audio") == "N", PATIENCE), option("enable-audio"))
        console.call("PUT", f"/strategies/{strategy}", {"name": "Upgrade lab", "options": {"enable-camera": "N"}})
        arrived = wait(lambda: applied(2), PATIENCE)
        check("upgrade: the new client proves itself and applies a change", arrived and option("enable-camera") == "N", option("enable-camera"))
        after = console.devices()[target]
        check("upgrade: the device keeps its record", all(before[key] == after[key] for key in kept), {key: after[key] for key in kept})

    subprocess.run([*FILES, "up", "-d", "--no-build", "--no-deps", "hbbr"], check=True, capture_output=True)
    group = console.call("POST", "/device-groups", {"name": "Lab admission"})["id"]
    built = sh(TARGET, "cat /etc/lab-client") != "rustdesk"
    print("note the target runs", "a client of ProteoDesk" if built else "the stock client", flush=True)
    if built:
        prepare()
    for arguments in (["--deploy", "--token", token], ["--assign", "--token", token, "--user_name", "bob", "--device_group_name", "Lab admission"]):
        code, text = run_client(TARGET, *arguments)
        check(f"the target runs {arguments[0]}", code == 0, text.splitlines()[-1:])
    device = console.devices()[target]["id"]
    if built:
        # A device that was enrolled while its client ran proves itself after the next start.
        restart()
        check("the target proves itself", wait(lambda: console.devices()[target]["verified"], PATIENCE), target)
    cases = {name.removeprefix("case_"): case for name, case in locals().items() if name.startswith("case_")}
    left_out = {"upgrade", "unmanaged" if built else "managed"}
    for name in sys.argv[1:] or [name for name in cases if name not in left_out]:
        print(f"# {name}", flush=True)
        cases[name]()
    sign_in(CONTROLLER, None)
    hbbs(url="")
    print("failed:", failures or "none")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
