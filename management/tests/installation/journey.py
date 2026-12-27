"""The journey of a new installation: console, first administrator, devices, sessions, restart, second setup.

Usage: sudo python3 journey.py   Run after the steps of management/deploy/README.md on the same computer.
API_URL is the address of the server, INSTALLATION its folder, AUTHORITY the certificate of the authority that signed for
it. SSL_CERT_FILE has to name the same certificate, so that this program trusts only that one.
ADMINISTRATOR is the name of the first administrator, "root" if it is not set.
VARIANT is "lan" for a server in the LAN of lan.sh, "proxy" for one there behind a proxy, "offline" for one from the
bundle in the folder BUNDLE, and not set for any other.
"""

import hashlib
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAB = HERE.parent / "lab"
sys.path.insert(0, str(LAB))

from admission import CONTROLLER, PASSWORD, SEED, TARGET, client_log, close, delay, logins, path, reason, registrations, sh, sign_in, start, types, wait  # noqa: E402
from enroll import ADMIN, Console, check, failures, rustdesk  # noqa: E402

URL = os.environ["API_URL"]
HOST = URL.removeprefix("https://")
INSTALLATION = Path(os.environ["INSTALLATION"])
AUTHORITY = Path(os.environ["AUTHORITY"]).read_bytes()
ACCOUNT = ADMIN | {"username": os.environ.get("ADMINISTRATOR", ADMIN["username"])}
SETTINGS = INSTALLATION / ".env"
CLIENTS = ["docker", "compose", "-f", str(LAB / "compose.yaml"), "-f", str(HERE / "clients.yaml")]
# hbbs asks for the key at the first heartbeat and knows the address after the next one, at most 15 seconds later.
HEARTBEAT = 16
NETWORK = "proteodesk-lab_lab"
# The network that Docker always has. It cannot reach the network of the clients.
OTHER_NETWORK = "bridge"
VARIANT = os.environ.get("VARIANT", "")
SETUP = {"": "Prepare the server", "lan": "Prepare the server in a private LAN", "proxy": "Prepare the server behind a proxy", "offline": "Install from the bundle"}[VARIANT]
SETUP_FOLDER = os.environ["BUNDLE"] if VARIANT == "offline" else HERE.parents[2]
IN_LAN = VARIANT in ("lan", "proxy")
if IN_LAN:
    CLIENTS += ["-f", str(HERE / "lan.yaml")]
    os.environ["SERVER_ADDRESS"] = "192.168.77.10"
SERVER_NETWORK, CONSOLE_ADDRESS, GATEWAY = "proteodesk_server", "172.31.253.2", "172.31.253.1"
CONSOLE_PORT = "127.0.0.1:8443:8443" if VARIANT == "proxy" else "443:8443"
CONSOLE_SETTINGS = HERE.parents[1] / "deploy/images/Caddyfile"
# Nobody has this address. A client writes it into its request.
FORGED = "203.0.113.66"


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


def inspect(name: str, wanted: str) -> str:
    return subprocess.run(["docker", "inspect", "--format", wanted, name], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def address(machine: list[str], network: str = NETWORK) -> str:
    return inspect(machine[2], f'{{{{(index .NetworkSettings.Networks "{network}").IPAddress}}}}')


def wrong_sign_in(machine: list[str], *options: str) -> int:
    """From the network of the machine, with headers that claim another address. Returns the exit code of curl."""
    network = f"--net=/proc/{inspect(machine[2], '{{.State.Pid}}')}/ns/net"
    # The last entry is the proxy that the console trusts, as if that had passed the request on.
    claims = (f"X-Forwarded-For: {FORGED}, {GATEWAY}", f"Forwarded: for={FORGED}", f"X-Real-IP: {FORGED}", "Content-Type: application/json")
    headers = [part for claim in claims for part in ("--header", claim)]
    body = json.dumps({"username": "bob", "password": "synthetic wrong one"})
    command = ["nsenter", network, "curl", "--silent", "--show-error", "--max-time", "10", "--cacert", os.environ["AUTHORITY"], *headers, "--data", body]
    return subprocess.run([*command, *options, f"{URL}/admin/v1/session"], check=False, stdout=subprocess.DEVNULL).returncode


def recorded(console: Console, machine: list[str], *options: str) -> str:
    """The address in the audit log after such a sign-in."""
    def newest() -> dict:
        return console.call("GET", "/audit?page_size=1")["items"][0]

    before, code, event = newest()["id"], wrong_sign_in(machine, *options), newest()
    if code != 0 or event["id"] == before or (event["action"], event["target"]) != ("session.refused", "bob"):
        return f"no record, curl ended with {code}"
    return event["changes"].get("address", "no address")


@contextmanager
def unprotected() -> Iterator[None]:
    """Runs the console in its place with settings that believe what a client says about its address."""
    strict, trusted = "\t\ttrusted_proxies_strict\n", "{$PROTEODESK_PROXY}"
    settings = CONSOLE_SETTINGS.read_text()
    if strict not in settings or trusted not in settings:
        raise SystemExit("the settings of the console have changed, so this check has to change too")
    settings = settings.replace(strict, "")
    if VARIANT == "lan":
        settings = settings.replace(trusted, "0.0.0.0/0")
    name = compose("ps", "--quiet", "console").stdout.strip()
    environment = [part for line in json.loads(inspect(name, "{{json .Config.Env}}")) for part in ("--env", line)]
    image = inspect(name, "{{.Config.Image}}")
    with tempfile.NamedTemporaryFile("w") as file:
        file.write(settings)
        file.flush()
        os.chmod(file.name, 0o644)
        mounts = [f"{file.name}:/etc/caddy/Caddyfile:ro"] + [f"{INSTALLATION}/keys/server.{kind}:/run/proteodesk/server.{kind}:ro" for kind in ("crt", "key")]
        volumes = [part for mount in mounts for part in ("--volume", mount)]
        place = ["--network", SERVER_NETWORK, "--ip", CONSOLE_ADDRESS, "--publish", CONSOLE_PORT]
        compose("stop", "console")
        try:
            subprocess.run(["docker", "run", "--detach", "--name", "unprotected-console", *place, *environment, *volumes, image], check=True, stdout=subprocess.DEVNULL)
            if not wait(healthy, 60):
                raise SystemExit("the console without protection does not answer")
            yield
        finally:
            subprocess.run(["docker", "rm", "--force", "unprotected-console"], check=True, stdout=subprocess.DEVNULL)
            compose("start", "console")
            wait(healthy, 60)


def client_addresses(console: Console) -> None:
    for name, machine in (("target", TARGET), ("controller", CONTROLLER)):
        found = recorded(console, machine)
        check(f"the audit log has the address of the {name}, not the one it claims", found == address(machine), found)
    if VARIANT == "proxy":
        # curl ends with 7 when nobody accepts the connection.
        refused = wrong_sign_in(CONTROLLER, "--connect-to", "::192.168.77.10:8443")
        check("no computer of the LAN reaches the console without the proxy", refused == 7, refused)
    subprocess.run(["docker", "network", "connect", SERVER_NETWORK, CONTROLLER[2]], check=True)
    found, own = recorded(console, CONTROLLER, "--connect-to", f"::{CONSOLE_ADDRESS}:8443"), address(CONTROLLER, SERVER_NETWORK)
    subprocess.run(["docker", "network", "disconnect", SERVER_NETWORK, CONTROLLER[2]], check=True)
    check("a client directly at the port of the console cannot forge it either", found == own != "", found)
    with unprotected():
        found = recorded(console, CONTROLLER)
        check("without the protection the same request is recorded with the forged address", found == FORGED, found)
    found = recorded(console, CONTROLLER)
    check("with the protection back it is the real one again", found == address(CONTROLLER), found)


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


def attempt(target: str, relay: bool, pairs: Callable[[], int] = relayed) -> tuple[bool, bool, str]:
    """One session. Whether it works, whether it takes the wanted way, and what was seen."""
    before = pairs()
    if not relay:
        delay("a direct session", "on")
    start(CONTROLLER, target)
    # Where nothing answers, the client gives up the direct way only after 18 seconds and takes the relay then.
    wait(lambda: "Received first video frame" in client_log(CONTROLLER), 40)
    works, way = types(CONTROLLER), path(CONTROLLER)
    # A client that hbbs sends to the relay does not log its path, so the pairs in hbbr are the proof.
    new = pairs() - before
    close(CONTROLLER)
    if not relay:
        delay("a direct session", "off")
    return works, new == 1 if relay else new == 0 and way not in ("Relay", "none"), f"{way}, {new} new pairs in hbbr"


def session(step: str, console: Console, target: str, relay: bool) -> None:
    def newest() -> dict:
        return console.call("GET", "/connections?page_size=1")["items"][0]

    kind = "relayed" if relay else "direct"
    before = console.call("GET", "/connections?page_size=1")["total"]
    works, right, found = attempt(target, relay)
    check(f"{step}: a {kind} session works", works, found)
    check(f"{step}: it is {kind}", right, found)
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


def start_clients(key: Path = INSTALLATION / "data/id_ed25519.pub", api_server: str = URL) -> None:
    # Without what they depend on in the laboratory: the servers there are not the ones to test.
    subprocess.run([*CLIENTS, "up", "-d", "--no-build", "--no-deps", "target", "controller"], check=True)
    for client in (TARGET, CONTROLLER):
        if not wait(lambda client=client: rustdesk(client, "--get-id")[1] != "", 60):
            raise SystemExit("a client did not start")
        trust = "cat > /usr/local/share/ca-certificates/authority.crt && update-ca-certificates"
        subprocess.run([*client[:2], "-i", *client[2:], "sh", "-c", trust], input=AUTHORITY, check=True, capture_output=True)
        for name, value in (("custom-rendezvous-server", HOST), ("api-server", api_server), ("key", key.read_text().strip())):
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
    check("the first administrator is made with the setup code", fetch("/admin/v1/setup", {"code": code, **ACCOUNT})[0] < 300, "")
    closed_setup("after the setup", code)
    console = Console(URL, ACCOUNT)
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
    if IN_LAN:
        found = console.call("GET", "/connections?page_size=1")["items"][0]["address"]
        check("the record of the session has the address of the controller", found == address(CONTROLLER), found)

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

    if IN_LAN:
        client_addresses(console)

    known, running = state(console), containers()
    again = subprocess.run([HERE / "documented.sh", SETUP], cwd=SETUP_FOLDER, capture_output=True, text=True)
    check("a second setup succeeds and says so", again.returncode == 0 and "Nothing was changed" in again.stdout, again.stdout.splitlines()[-1:])
    check("a second setup changes no file", files() == before, len(before))
    compose("up", "-d")
    check("a second setup changes no container", containers() == running and state(console) == known, len(running))
    check("the server still runs", healthy() and sh(TARGET, "echo ok") == "ok", "")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
