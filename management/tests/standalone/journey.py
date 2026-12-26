"""The journey of run.sh: set up, work, upgrade the service, work, upgrade hbbs and hbbr, work, restart, work. Then nothing of ours may have asked for the internet."""

import json
import os
import re
import ssl
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
LAB = HERE.parent / "lab"
sys.path.insert(0, str(LAB))

import admission  # noqa: E402
import strategy  # noqa: E402
from admission import CONTROLLER, SEED, TARGET, client_log, close, logins, path, reason, registrations, relayed, sh, sign_in, start, types, wait  # noqa: E402
from enroll import ADMIN, Console, check, failures, run_client  # noqa: E402

BUILT = os.environ["STANDALONE_CLIENT"] == "built"
COMPOSE = ["docker", "compose", "-f", str(LAB / "compose.yaml"), "-f", str(LAB / "hbbs.yaml"), "-f", str(HERE / "compose.yaml")]
if BUILT:
    COMPOSE += ["-f", str(LAB / "built.yaml")]
PROGRAM = "/usr/local/bin/proteodesk"
SERVER_PROGRAM = f"readlink /proc/$(pgrep -f '^{PROGRAM} --server' | head -1)/exe"
URL = os.environ["API_URL"]
CONSOLE = "https://localhost:8443"
OUTSIDE = "1.1.1.1"
ASKED = "proteodesk-control.example"
ADDRESSES = {
    "172.31.77.10": "database",
    "172.31.77.11": "management",
    "172.31.77.12": "caddy",
    "172.31.77.13": "hbbs",
    "172.31.77.14": "hbbr",
    "172.31.77.15": "target",
    "172.31.77.16": "controller",
    "172.31.77.17": "alone",
    "172.31.77.18": "alone-stock",
}
# While a container is away, the resolver of Docker passes its name on like any other. That is not a question of ours.
INSIDE = {f"name {name}." for name in (*ADDRESSES.values(), "api")}
CLIENTS = {"target", "controller", "alone", "alone-stock"}
ALONE = ["docker", "exec", "proteodesk-lab-alone-1"]
VENDOR = "name api.rustdesk.com."  # The older hbbs still asks it for updates.
PUBLIC = re.compile(r"name (.*\.)?rustdesk\.com\.$")  # The servers of RustDesk for everybody.


def compose(*arguments: str) -> str:
    return subprocess.run([*COMPOSE, *arguments], check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def post(url: str, body: dict) -> tuple[int, str]:
    request = urllib.request.Request(url, json.dumps(body).encode(), {"Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(request) as reply:
            return reply.status, reply.read().decode()
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()


def healthy() -> bool:
    try:
        with urllib.request.urlopen(f"{URL}/admin/v1/health", timeout=5) as reply:
            return reply.status == 200
    except OSError:
        return False


def migration() -> int:
    return int(compose("exec", "-T", "database", "psql", "-XAtqU", "postgres", "-c", "SELECT max(version) FROM _sqlx_migrations"))


def fetch(address: str) -> tuple[int, str]:
    """From the console, whose certificate is for localhost."""
    done = subprocess.run(
        ["curl", "-ksS", "--resolve", "localhost:8443:172.31.77.12", "-w", "\n%{http_code}", address], check=True, stdout=subprocess.PIPE, text=True, errors="replace"
    )
    text, _, status = done.stdout.rpartition("\n")
    return int(status), text


def console_pages(step: str) -> None:
    for page in ("/", "/sign-in/"):
        status, text = fetch(CONSOLE + page)
        files = set(re.findall(r'(?:src|href)="([^"]+)"', text))
        outside = sorted(file for file in files if re.match(r"(https?:)?//", file))
        missing = sorted(file for file in files - set(outside) if fetch(CONSOLE + file)[0] != 200)
        check(f"{step}: console page {page} with its files", status == 200 and bool(files) and not outside and not missing, (status, len(files), outside, missing))


def work(step: str, console: Console, target: str) -> None:
    """A direct and a relayed session, a refusal, and the record of each."""

    def newest() -> dict:
        return console.call("GET", "/connections?page_size=1")["items"][0]

    for relay, kind in (("N", "TCP punch"), ("Y", "Relay")):
        admission.hbbs(relay=relay, files=COMPOSE)
        sign_in(CONTROLLER, "bob")
        before, pairs = console.call("GET", "/connections?page_size=1")["total"], relayed()
        start(CONTROLLER, target)
        time.sleep(5)
        check(f"{step}: a session works, {kind}", types(CONTROLLER), path(CONTROLLER))
        # A client that hbbs sends to the relay does not log its path, so there the new pair in hbbr is the proof.
        new = relayed() - pairs
        check(f"{step}: its path, {kind}", new == 1 if relay == "Y" else new == 0 and kind in path(CONTROLLER), f"{path(CONTROLLER)}, {new} new pairs in hbbr")
        close(CONTROLLER)
        ended = wait(lambda: newest()["state"] == "ended")
        total = console.call("GET", "/connections?page_size=1")["total"]
        check(f"{step}: its record, {kind}", ended and total == before + 1 and newest()["user"] == "bob", newest())
    sign_in(CONTROLLER, None)
    before = logins(), relayed()
    start(CONTROLLER, target)
    told = wait(lambda: "Connection closed" in client_log(CONTROLLER), 40)
    time.sleep(5)
    check(f"{step}: without signing in the session is refused", told and (logins(), relayed()) == before, reason(CONTROLLER))
    close(CONTROLLER)
    check(f"{step}: the refusal is recorded", (newest()["allowed"], newest()["reason"]) == (False, "signed_out"), newest())


def state(console: Console) -> dict:
    devices = {key: (row["owner"], (row["device_group"] or {}).get("name"), row["enrolled"]) for key, row in console.devices().items()}
    users = sorted(row["username"] for row in console.call("GET", "/users?page_size=100")["items"])
    return {"users": users, "devices": devices, "connections": console.call("GET", "/connections?page_size=1")["total"]}


def recorded() -> list[str]:
    return Path(os.environ["STANDALONE_OUTBOUND"]).read_text().splitlines()


def server_key() -> str:
    return compose("cp", "hbbs:/root/id_ed25519.pub", "-")


def outbound(upgraded: int) -> None:
    """Which container sent what out of the network. What a stock client sends is only a note.

    The first lines, "upgraded" many, are from the time of the older hbbs.
    """
    found: dict[str, dict[str, int]] = {}
    lines, older = recorded(), 0
    for number, line in enumerate(lines):
        packet = re.search(r"IP (\d+\.\d+\.\d+\.\d+)[^ ]* > ([^ ]+): (.*)", line)
        if not packet:
            raise SystemExit(f"unknown line of the recorder: {line}")
        source, to, rest = packet.groups()
        name = re.search(r" (?:A|AAAA|HTTPS|SRV|TXT|PTR)\? ([^ ]+)", rest)
        what = f"name {name[1]}" if name else f"address {to}"
        if what in INSIDE:
            continue
        if number < upgraded and ADDRESSES.get(source) == "hbbs" and what == VENDOR:
            older += 1
            continue
        seen = found.setdefault(ADDRESSES.get(source, source), {})
        seen[what] = seen.get(what, 0) + 1
    for container, seen in sorted(found.items()):
        for what, count in sorted(seen.items()):
            print(f"note outbound | {container} | {what} | {count} packets", flush=True)
    control = found.get("controller", {})
    check("the recorder sees a name and an address outside", any(ASKED in what for what in control) and any(OUTSIDE in what for what in control), len(lines))
    check("the older hbbs asked the vendor for updates, so it was the older one", older > 0, older)
    ours = {container: sorted(seen) for container, seen in found.items() if container not in CLIENTS}
    check("no server container asks for anything outside", not ours, ours)
    if BUILT:
        theirs = sorted(found.get("target", {}))
        check("the built client asks for nothing outside", not theirs, theirs)
        by_itself = sorted(found.get("alone", {}))
        check("a built client without a server asks for nothing outside", not by_itself, by_itself)
        stock = sorted(found.get("alone-stock", {}))
        check("a stock client without a server asks a public one, so the recorder would show it", any(PUBLIC.match(what) for what in stock), stock)


def without_server() -> None:
    """The built client that nobody gives a server runs, and it has none."""
    ready = wait(lambda: run_client(ALONE, "--get-id")[1] != "", 60)
    program = sh(ALONE, SERVER_PROGRAM)
    server = run_client(ALONE, "--option", "custom-rendezvous-server")[1]
    check("a built client without a server runs", ready and program == PROGRAM and server == "", (program, server))


def asked_without_server() -> None:
    """Whom the commands of a client without a server ask. Only a note: a person runs them, the client does not by itself."""
    for arguments in (["--deploy", "--token", "synthetic"], ["--assign", "--token", "synthetic", "--user_name", "bob"]):
        before = len(recorded())
        code, text = run_client(ALONE, *arguments)
        time.sleep(3)
        names = {name for line in recorded()[before:] for name in re.findall(r"172\.31\.77\.17\D.* (?:A|AAAA)\? ([^ ]+)", line)}
        print(f"note without a server | {arguments[0]} | exit {code} | asks for {sorted(names) or 'nothing'} | {text.splitlines()[-1:]}", flush=True)


def built_client(console: Console, group: str) -> None:
    """The target is the built client, and it proves itself to the service, which it does only over a trusted certificate."""
    program = sh(TARGET, SERVER_PROGRAM)
    check("the target runs the built client", program == PROGRAM, program)
    policy = console.call("POST", "/strategies", {"name": "Standalone", "options": {"enable-remote-printer": "N"}})["id"]
    console.call("PUT", f"/device-groups/{group}/strategy", {"strategy_id": policy})
    check("the built client takes its strategy from its own server", wait(lambda: strategy.option("enable-remote-printer") == "N", strategy.PATIENCE), "")


def main() -> int:
    if not wait(healthy, 60):
        raise SystemExit("the service does not run")
    old = migration()
    code = compose("exec", "-T", "management", "/service", "setup-code")
    setup = f"{URL}/admin/v1/setup"
    check("the first administrator is made with the setup code", post(setup, {"code": code, **ADMIN})[0] < 300, "")
    again = post(setup, {"code": code, "username": "second", "password": ADMIN["password"]})
    check("the setup code works only once", 400 <= again[0] < 500, again)
    console = Console(URL)
    bob = SEED["users"]["bob"]
    console.call("POST", "/users", {"username": "bob", "password": bob["password"]})
    group = console.call("POST", "/device-groups", {"name": "Machines"})["id"]
    token = console.call("POST", "/tokens", {"name": "Setup", "scopes": ["enroll", "assign"], "days": 1})["token"]
    for client in (TARGET, CONTROLLER):
        run_client(client, "--option", "api-server", "http://api:21114")
    if BUILT:
        os.environ["LAB_PROXY"] = compose("ps", "-q", "caddy")
        strategy.trust_certificate()
        run_client(TARGET, "--option", "api-server", strategy.ADDRESS)
    target = run_client(TARGET, "--get-id")[1]
    for arguments in (["--deploy", "--token", token], ["--assign", "--token", token, "--user_name", "bob", "--device_group_name", "Machines"]):
        done, text = run_client(TARGET, *arguments)
        check(f"the target runs {arguments[0]}", done == 0, text.splitlines()[-1:])
    if BUILT:
        built_client(console, group)
        without_server()
    console_pages("before")
    work("before", console, target)

    kept = state(console)
    os.environ["STANDALONE_SERVICE"] = os.environ["STANDALONE_NEW"]
    compose("up", "-d", "--no-build", "--no-deps", "management")
    check("the upgraded service runs", wait(lambda: healthy() and migration() > old, 60), (old, migration()))
    check("the upgrade keeps accounts, devices and records", state(console) == kept, kept)
    console_pages("after the upgrade")
    work("after the upgrade", console, target)

    kept, key = state(console), server_key()
    os.environ["STANDALONE_SERVERS"] = os.environ["STANDALONE_NEW_SERVERS"]
    compose("up", "-d", "--no-build", "--no-deps", "hbbr")
    admission.hbbs(files=COMPOSE)
    upgraded = len(recorded())
    check("the upgrade of hbbs and hbbr keeps the key of the server", server_key() == key, "")
    check("the upgrade of hbbs and hbbr keeps accounts, devices and records", state(console) == kept, kept)
    work("after the upgrade of hbbs and hbbr", console, target)

    kept, asked = state(console), registrations()
    compose("restart")
    check("the service runs after the restart", wait(healthy, 90), "")
    # The target asks for its key again only when hbbs has started anew.
    check("the target is registered after the restart", wait(lambda: registrations() > asked, 90), "")
    check("the restart keeps accounts, devices, records and the session of the console", state(console) == kept, kept)
    console_pages("after the restart")
    work("after the restart", console, target)
    if BUILT:
        without_server()

    account = next(row["id"] for row in console.call("GET", "/users?page_size=100")["items"] if row["username"] == "bob")
    login = {"username": "bob", "password": bob["password"], "id": "standalone", "uuid": "c3RhbmRhbG9uZQ=="}
    allowed = "access_token" in post(f"{URL}/api/login", login)[1]
    console.call("PATCH", f"/users/{account}", {"disabled": True})
    status, text = post(f"{URL}/api/login", login)
    check("an account signs in until it is disabled", allowed and "access_token" not in text, (status, text))

    # Proves that the recorder works and that the way out is closed.
    left = subprocess.run([*CONTROLLER, "nc", "-z", "-w", "3", OUTSIDE, "443"], check=False, capture_output=True).returncode
    check("the way out is closed", left != 0, left)
    sh(CONTROLLER, f"getent hosts {ASKED}")
    time.sleep(3)
    outbound(upgraded)
    if BUILT:
        asked_without_server()
    print("failed:", failures or "none")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
