"""The journey of a new installation: console, first administrator, devices, sessions, restart, second setup.

Usage: sudo python3 journey.py   Run after the steps of management/deploy/README.md on the same computer.
API_URL is the address of the server, INSTALLATION its folder, AUTHORITY the certificate of the authority that signed for
it. SSL_CERT_FILE has to name the same certificate, so that this program trusts only that one.
"""

import hashlib
import json
import os
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAB = HERE.parent / "lab"
sys.path.insert(0, str(LAB))

from admission import CONTROLLER, PASSWORD, SEED, TARGET, client_log, close, logins, path, reason, registrations, sh, sign_in, start, types, wait  # noqa: E402
from enroll import ADMIN, Console, check, failures, rustdesk  # noqa: E402

URL = os.environ["API_URL"]
HOST = URL.removeprefix("https://")
INSTALLATION = Path(os.environ["INSTALLATION"])
AUTHORITY = Path(os.environ["AUTHORITY"]).read_bytes()
SETTINGS = INSTALLATION / ".env"
CLIENTS = ["docker", "compose", "-f", str(LAB / "compose.yaml"), "-f", str(HERE / "clients.yaml")]
# hbbs asks for the key at the first heartbeat and knows the address after the next one, at most 15 seconds later.
HEARTBEAT = 16
NETWORK = "proteodesk-lab_lab"
# The network that Docker always has. It cannot reach the network of the clients.
OTHER_NETWORK = "bridge"


def compose(*arguments: str, passed: bool = True) -> subprocess.CompletedProcess[str]:
    """In the folder of the installation and without options, as the README shows it."""
    return subprocess.run(["docker", "compose", *arguments], cwd=INSTALLATION, check=passed, stdout=subprocess.PIPE, stderr=None if passed else subprocess.PIPE, text=True)


def fetch(path: str, body: dict | None = None) -> tuple[int, str]:
    data = None if body is None else json.dumps(body).encode()
    try:
        with urllib.request.urlopen(urllib.request.Request(URL + path, data, {"Content-Type": "application/json"}), timeout=10) as reply:
            return reply.status, reply.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def healthy() -> bool:
    try:
        return fetch("/admin/v1/health")[0] == 200
    except OSError:
        return False


def closed(port: int) -> bool:
    with socket.socket() as connection:
        connection.settimeout(5)
        return connection.connect_ex(("127.0.0.1", port)) != 0


def relayed() -> int:
    """hbbr reports a pair when both sides of a relayed session have arrived."""
    return compose("logs", "hbbr").stdout.count("got paired")


def move(source: str, destination: str) -> None:
    """Put the controller into another network."""
    subprocess.run(["docker", "network", "disconnect", source, CONTROLLER[2]], check=True)
    subprocess.run(["docker", "network", "connect", destination, CONTROLLER[2]], check=True)
    time.sleep(HEARTBEAT)


def files() -> dict[str, tuple]:
    """What setup.sh made and the key pair of hbbs: owner, mode and content of each file, never the content itself."""
    found = [INSTALLATION / name for name in ("compose.yaml", "start.yaml", ".env", "images.env")]
    found += [*(INSTALLATION / "keys").iterdir(), *(INSTALLATION / "data").glob("id_ed25519*")]
    return {str(file): (file.stat().st_uid, file.stat().st_mode, hashlib.sha256(file.read_bytes()).hexdigest()) for file in found}


def containers() -> set[str]:
    return set(compose("ps", "--quiet").stdout.split())


def state(console: Console) -> tuple:
    devices = {key: (row["owner"], (row["device_group"] or {}).get("name"), row["enrolled"]) for key, row in console.devices().items()}
    users = sorted(row["username"] for row in console.call("GET", "/users?page_size=100")["items"])
    return users, devices, console.call("GET", "/connections?page_size=1")["total"]


def registered(change) -> bool:
    """After the change, the target registers with an hbbs that has started anew."""
    asked = registrations()
    change()
    if not wait(lambda: registrations() > asked, 90):
        return False
    time.sleep(HEARTBEAT)
    return True


def session(step: str, console: Console, target: str, relay: bool) -> None:
    def newest() -> dict:
        return console.call("GET", "/connections?page_size=1")["items"][0]

    kind = "relayed" if relay else "direct"
    before, pairs = console.call("GET", "/connections?page_size=1")["total"], relayed()
    start(CONTROLLER, target)
    time.sleep(5)
    check(f"{step}: a {kind} session works", types(CONTROLLER), path(CONTROLLER))
    # A client that hbbs sends to the relay does not log its path, so the pairs in hbbr are the proof.
    new = relayed() - pairs
    check(f"{step}: it is {kind}", new == 1 if relay else new == 0 and path(CONTROLLER) not in ("Relay", "none"), f"{path(CONTROLLER)}, {new} new pairs in hbbr")
    close(CONTROLLER)
    ended = wait(lambda: newest()["state"] == "ended")
    total = console.call("GET", "/connections?page_size=1")["total"]
    check(f"{step}: the console has its record", ended and total == before + 1 and newest()["user"] == "bob", (total - before, newest()["state"]))


def refused_without_sign_in(target: str) -> None:
    sign_in(CONTROLLER, None)
    before = logins(), relayed()
    start(CONTROLLER, target)
    told = wait(lambda: "Connection closed" in client_log(CONTROLLER), 40)
    time.sleep(5)
    check("without signing in the session is refused", told and (logins(), relayed()) == before, reason(CONTROLLER))
    sign_in(CONTROLLER, "bob")


def start_clients() -> None:
    # Without what they depend on in the laboratory: the servers there are not the ones to test.
    subprocess.run([*CLIENTS, "up", "-d", "--no-build", "--no-deps", "target", "controller"], check=True)
    key = (INSTALLATION / "data/id_ed25519.pub").read_text().strip()
    for client in (TARGET, CONTROLLER):
        if not wait(lambda client=client: rustdesk(client, "--get-id")[1] != "", 60):
            raise SystemExit("a client did not start")
        trust = "cat > /usr/local/share/ca-certificates/authority.crt && update-ca-certificates"
        subprocess.run([*client[:2], "-i", *client[2:], "sh", "-c", trust], input=AUTHORITY, check=True, capture_output=True)
        for name, value in (("custom-rendezvous-server", HOST), ("api-server", URL), ("key", key)):
            rustdesk(client, "--option", name, value)
    rustdesk(TARGET, "--password", PASSWORD)


def closed_setup(step: str, code: str) -> None:
    check(f"{step}: the console offers no setup", json.loads(fetch("/admin/v1/setup")[1]) == {"required": False}, "")
    again = fetch("/admin/v1/setup", {"code": code, "username": "second", "password": ADMIN["password"]})
    check(f"{step}: the used setup code is refused", 400 <= again[0] < 500, again)
    more = compose("exec", "management", "proteodesk-management", "setup-code", passed=False)
    check(f"{step}: there is no new setup code", more.returncode != 0 and "already exists" in more.stderr, more.stderr.strip()[-120:])


def main() -> int:
    page = fetch("/")
    check("the console answers over HTTPS", page[0] == 200 and "ProteoDesk" in page[1], page[0])
    check("the service answers behind the console", healthy(), "")
    # The console has no such page, so it answers 404 itself.
    check("the question of hbbs has no way in from outside", fetch("/internal/v1/admission", {})[0] in (404, 405), "")
    check("the database and the service have no port outside", closed(5432) and closed(21114), "")
    health = compose("ps", "--format", "{{.Service}} {{.Health}}").stdout.split("\n")
    check("every service is healthy", sorted(filter(None, health)) == [f"{name} healthy" for name in ("console", "database", "hbbr", "hbbs", "management")], health)

    code = compose("exec", "management", "proteodesk-management", "setup-code").stdout.strip()
    check("the first administrator is made with the setup code", fetch("/admin/v1/setup", {"code": code, **ADMIN})[0] < 300, "")
    closed_setup("after the setup", code)
    console = Console(URL)
    console.call("POST", "/users", {"username": "bob", "password": SEED["users"]["bob"]["password"]})
    console.call("POST", "/device-groups", {"name": "Machines"})
    token = console.call("POST", "/tokens", {"name": "Setup", "scopes": ["enroll", "assign"], "days": 1})["token"]

    start_clients()
    target = rustdesk(TARGET, "--get-id")[1]
    check("the target registers with hbbs", wait(lambda: f"update_pk {target} " in compose("logs", "hbbs").stdout, 60), "")
    time.sleep(HEARTBEAT)
    for arguments in (["--deploy", "--token", token], ["--assign", "--token", token, "--user_name", "bob", "--device_group_name", "Machines"]):
        done, text = rustdesk(TARGET, *arguments)
        check(f"the target runs {arguments[0]}", done == 0, text.splitlines()[-1:])
    row = console.devices().get(target, {})
    check("the console shows the device", row.get("enrolled") is True and row.get("owner") == "bob", row.get("owner"))
    refused_without_sign_in(target)
    session("new", console, target, relay=False)

    kept = SETTINGS.read_bytes()
    SETTINGS.write_bytes(kept + b"PROTEODESK_ALWAYS_USE_RELAY=Y\n")
    check("the target registers after the change of a setting", registered(lambda: compose("up", "-d")), "")
    # The effect of the setting is a case of the laboratory. Here both clients have the same address for hbbs, which
    # then always lets them try the direct way first.
    check("the setting reaches hbbs", "ALWAYS_USE_RELAY=Y" in compose("logs", "hbbs").stdout, "")
    SETTINGS.write_bytes(kept)
    check("the target registers after the setting is back", registered(lambda: compose("up", "-d")), "")

    move(NETWORK, OTHER_NETWORK)
    session("without a direct way", console, target, relay=True)
    move(OTHER_NETWORK, NETWORK)

    known, before = state(console), files()
    for step, change in (("after a restart", [["restart"]]), ("after down and up", [["down"], ["up", "-d"]])):
        check(f"{step}: the target registers", registered(lambda change=change: [compose(*arguments) for arguments in change]), "")
        check(f"{step}: the service answers", wait(healthy, 90), "")
        check(f"{step}: keys and settings are the same", files() == before, len(before))
        check(f"{step}: accounts, devices and records are the same", state(console) == known, "")
        closed_setup(step, code)
    session("after the restarts", console, target, relay=False)

    known, running = state(console), containers()
    again = subprocess.run([HERE / "documented.sh", "Prepare the server"], cwd=HERE.parents[2], capture_output=True, text=True)
    check("a second setup succeeds and says so", again.returncode == 0 and "Nothing was changed" in again.stdout, again.stdout.splitlines()[-1:])
    check("a second setup changes no file", files() == before, len(before))
    compose("up", "-d")
    check("a second setup changes no container", containers() == running and state(console) == known, len(running))
    check("the server still runs", healthy() and sh(TARGET, "echo ok") == "ok", "")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
