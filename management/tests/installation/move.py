"""The guides MIGRATION.md and BACKUP.md, seen by two stock clients that keep their settings.

Usage: sudo python3 move.py old | accounts | stopped | moved | damaged | restored | returned
old       starts a stock server with synthetic devices and both clients, and remembers them in the file OLD_STATE
accounts  makes the first administrator of the new server
stopped   after the rehearsal: nobody can connect, and the new server has none of the data yet
moved     after the move: the same key, devices and settings, and sessions of people who sign in
damaged   after update.py before and a backup: changes the data, the settings and the keys
restored  after update.py returned: what a restore on the same computer takes away
returned  after the way back: the old server with its data
The other variables are those of journey.py and update.py. ADMINISTRATOR is the name of the first administrator.
"""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

import journey
import update
from admission import CONTROLLER, SEED, TARGET, registrations, sign_in, wait
from enroll import Console, check, failures, rustdesk

OLD_STATE = Path(os.environ["OLD_STATE"])
# The server of the original project, as in ../lab/compose.yaml, and the names in MIGRATION.md.
STOCK = "rustdesk/rustdesk-server@sha256:8ecdab65deb7c84652a626380e31d11a8f1fbafd97916d57f95c20628f943c00"
OLD = Path("/srv/rustdesk/data")
NEW = journey.INSTALLATION / "data"
KEY, DATABASE = "id_ed25519.pub", "db_v2.sqlite3"
PEERS = journey.HERE.parent / "migration/peers.py"
# With one whose ID is too long for the management service. Only hbbs keeps that one.
SYNTHETIC = 50
FIRST = "900000001"
CLIENTS = 2
# The relay of the stock server can lose a session when both sides arrive at the same moment.
STOCK_TRIES = 3
LATE = "late"


def docker(*arguments: str) -> str:
    done = subprocess.run(["docker", *arguments], check=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    return done.stdout


def rows(folder: Path) -> list[str]:
    """Devices of hbbs with their keys. Without a database there are none."""
    if not (folder / DATABASE).exists():
        return []
    return subprocess.run([sys.executable, PEERS, "rows", folder / DATABASE], check=True, stdout=subprocess.PIPE, text=True).stdout.splitlines()


def settings() -> dict[str, list[str]]:
    """What each client knows of itself and of its server."""
    options = ("custom-rendezvous-server", "relay-server", "key", "api-server")
    return {machine[2]: [rustdesk(machine, "--get-id")[1], *(rustdesk(machine, "--option", name)[1] for name in options)] for machine in (TARGET, CONTROLLER)}


def stock_pairs() -> int:
    return docker("logs", "hbbr").count("got paired")


def stock_sessions(step: str) -> None:
    target = rustdesk(TARGET, "--get-id")[1]

    def session(relay: bool) -> None:
        kind = "relayed" if relay else "direct"
        for number in range(STOCK_TRIES if relay else 1):
            works, right, found = journey.attempt(target, relay, stock_pairs)
            print("note", step, kind, "session, attempt", number + 1, found, flush=True)
            if works:
                break
        check(f"{step}: a {kind} session through the old server works", works and right, found)

    session(relay=False)
    journey.move(journey.NETWORK, journey.OTHER_NETWORK)
    session(relay=True)
    journey.move(journey.OTHER_NETWORK, journey.NETWORK)


def registered_since(count: int) -> bool:
    if not wait(lambda: registrations() > count, 120):
        return False
    time.sleep(journey.HEARTBEAT)
    return True


def count_from_here(state: Path) -> None:
    """The next registration has to come from the server that starts next."""
    state.write_text(json.dumps(json.loads(state.read_text()) | {"registrations": registrations()}))


def old() -> None:
    volume = ["--volume", f"{OLD}:/root"]
    for name, options in (("hbbs", ["-r", journey.HOST, "-k", "_"]), ("hbbr", ["-k", "_"])):
        docker("run", "--detach", "--name", name, "--network", "host", "--restart", "unless-stopped", *volume, STOCK, name, *options)
        if not wait(lambda name=name: "Listening on tcp" in docker("logs", name), 60):
            raise SystemExit("the old server did not start")
    docker("stop", "hbbs", "hbbr")
    subprocess.run([sys.executable, PEERS, "fill", OLD / DATABASE, str(SYNTHETIC)], check=True)
    docker("start", "hbbs", "hbbr")
    journey.start_clients(OLD / KEY, "")
    check("both clients register with the old server", wait(lambda: len(rows(OLD)) == SYNTHETIC + CLIENTS, 90), len(rows(OLD)))
    time.sleep(journey.HEARTBEAT)
    stock_sessions("before")
    OLD_STATE.write_text(json.dumps({"rows": rows(OLD), "key": (OLD / KEY).read_text(), "settings": settings(), "registrations": registrations()}))


def accounts() -> None:
    code = journey.compose("exec", "management", "proteodesk-management", "setup-code").stdout.strip()
    check("the first administrator is made with the setup code", journey.fetch("/admin/v1/setup", {"code": code, **journey.ACCOUNT})[0] < 300, "")
    Console(journey.URL, journey.ACCOUNT).call("POST", "/users", {"username": "bob", "password": SEED["users"]["bob"]["password"]})


def stopped(console: Console, before: dict) -> None:
    works, _, found = journey.attempt(rustdesk(TARGET, "--get-id")[1], False, stock_pairs)
    check("stopped: nobody can connect", not works, found)
    check("stopped: the new server has no device and no key from the rehearsal", (rows(NEW), console.devices(), (NEW / KEY).exists()) == ([], {}, False), "")
    check("stopped: the old server has its devices", rows(OLD) == before["rows"], len(before["rows"]))


def moved(console: Console, before: dict) -> None:
    check("moved: the clients register by themselves", registered_since(before["registrations"]), registrations())
    check("moved: the clients have the settings from before", settings() == before["settings"], "")
    check("moved: the key is the same", (NEW / KEY).read_text() == before["key"], "")
    check("moved: hbbs has the same devices", rows(NEW) == before["rows"], len(rows(NEW)))
    ids = {line.split()[1] for line in before["rows"] if len(line.split()[1]) <= 64}
    devices = console.devices()
    check("moved: the console has every device that it can use", devices.keys() == ids and len(ids) == SYNTHETIC + CLIENTS - 1, len(devices))
    owners = {(row["owner"], row["enrolled"], row["verified"]) for row in devices.values()}
    check("moved: they belong to the administrator and are not verified", owners == {(journey.ACCOUNT["username"], False, False)}, owners)

    target = rustdesk(TARGET, "--get-id")[1]
    journey.refused_without_sign_in(target)
    # "Let people sign in" in MIGRATION.md.
    bob = next(user["id"] for user in console.call("GET", "/users?page_size=100")["items"] if user["username"] == "bob")
    console.call("PATCH", f"/devices/{devices[target]['id']}", {"owner_id": bob})
    for machine in (TARGET, CONTROLLER):
        rustdesk(machine, "--option", "api-server", journey.URL)
    sign_in(CONTROLLER, "bob")
    journey.session("moved", console, target, relay=False)
    journey.move(journey.NETWORK, journey.OTHER_NETWORK)
    journey.session("moved, without a direct way", console, target, relay=True)
    journey.move(journey.OTHER_NETWORK, journey.NETWORK)


def damaged(console: Console) -> None:
    saved = json.loads(update.STATE.read_text())
    bob = next(user["id"] for user in console.call("GET", "/users?page_size=100")["items"] if user["username"] == "bob")
    console.call("POST", "/users", {"username": LATE, "password": SEED["users"]["bob"]["password"]})
    console.call("PATCH", f"/devices/{console.devices()[FIRST]['id']}", {"owner_id": bob})
    # Without the files that Compose needs to find the server.
    names = [name for name in saved["files"] if not name.endswith((".yaml", ".env"))]
    for name in names:
        Path(name).write_text("damaged\n")
    with journey.SETTINGS.open("a") as file:
        file.write("# damaged\n")
    now = update.look(console)
    different = {name for name in saved["files"] if now["files"][name] != saved["files"][name]}
    check("damaged: every key and the settings are different", different == {*names, str(journey.SETTINGS)} and len(names) >= 5, sorted(different))
    (users, devices, _), (old_users, old_devices, _) = now["state"], saved["state"]
    check("damaged: accounts and devices are different", users != old_users and devices != old_devices, users)
    # The backup has started hbbs anew.
    check("damaged: the clients register after the backup", registered_since(saved["registrations"]), "")
    count_from_here(update.STATE)


def restored(console: Console) -> None:
    disabled = [name for name, row in console.devices().items() if row["disabled"]]
    check("restored: only the device that got another owner after the backup is disabled", disabled == [FIRST], disabled)
    count_from_here(OLD_STATE)


def returned(before: dict) -> None:
    check("returned: the clients register by themselves", registered_since(before["registrations"]), registrations())
    check("returned: the old server has its devices", rows(OLD) == before["rows"], len(before["rows"]))
    check("returned: the old server has its key", (OLD / KEY).read_text() == before["key"], "")
    works, _, _ = journey.attempt(rustdesk(TARGET, "--get-id")[1], False, stock_pairs)
    # The client waits for a key exchange that the stock server does not know.
    check("returned: a client that is signed in cannot connect", not works, journey.reason(CONTROLLER))
    sign_in(CONTROLLER, None)
    stock_sessions("returned")
    check("returned: the console still answers", journey.healthy(), "")
    policy = [journey.inspect(name, "{{.HostConfig.RestartPolicy.Name}}") for name in ("hbbs", "hbbr")]
    check("returned: the old server starts again with the computer", policy == ["unless-stopped"] * 2, policy)


def main() -> int:
    step = sys.argv[1]
    console_steps = {"damaged": damaged, "restored": restored}
    move_steps = {"stopped": stopped, "moved": moved}
    if step == "old":
        old()
    elif step == "accounts":
        accounts()
    elif step == "returned":
        returned(json.loads(OLD_STATE.read_text()))
        count_from_here(update.STATE)
    elif step in console_steps:
        console_steps[step](Console(journey.URL, journey.ACCOUNT))
    elif step in move_steps:
        move_steps[step](Console(journey.URL, journey.ACCOUNT), json.loads(OLD_STATE.read_text()))
    else:
        raise SystemExit(__doc__)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
