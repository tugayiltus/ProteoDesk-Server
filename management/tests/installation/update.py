"""The update of a server from a newer bundle, seen from outside. Runs after journey.py, with its clients and accounts.

Usage: sudo python3 update.py before | updated | client-refused | client-added | returned
       sudo python3 update.py candidate-refused VERSION REASON | candidate-added VERSION
before          remembers the server in the file STATE
updated         after the update: a new version with the same data, keys and settings
client-refused  a changed client release in the folder of the updates is refused
client-added    the unchanged one is accepted
candidate-...   the same for the release candidate of the server
returned        after going back: the server of "before"
The other variables are those of journey.py.
"""

import json
import os
import stat
import sys
import time
import urllib.error
from pathlib import Path

import journey
from admission import CONTROLLER, TARGET, registrations, sign_in, wait
from enroll import Console, check, failures, rustdesk

STATE = Path(os.environ["STATE"])
SERVICES = ("console", "database", "hbbr", "hbbs", "management")
# The version of the client release that test_release signs.
CLIENT_VERSION = "1.5.5"
SEALING_KEY = str(journey.INSTALLATION / "keys/secrets.key")
MIGRATION = "SELECT max(version) FROM _sqlx_migrations"


def version() -> dict:
    images = {name: journey.inspect(journey.compose("ps", "--quiet", name).stdout.strip(), "{{.Config.Image}}") for name in SERVICES}
    migration = journey.compose("exec", "-T", "database", "psql", "-XAtq", "-U", "proteodesk", "-d", "proteodesk", "-c", MIGRATION).stdout.strip()
    return {"images": images, "migration": int(migration), "settings": (journey.INSTALLATION / "images.env").read_text()}


def kept_files() -> dict:
    """What an update must not touch: the settings, the keys and the key pair of hbbs."""
    replaced = {str(journey.INSTALLATION / name) for name in ("compose.yaml", "start.yaml", "images.env")}
    return {name: list(content) for name, content in journey.files().items() if name not in replaced}


def look(console: Console) -> dict:
    # Through JSON, so that it compares with what the file has.
    return json.loads(json.dumps({"version": version(), "files": kept_files(), "state": journey.state(console), "registrations": registrations()}))


def works(step: str, console: Console, before: dict) -> None:
    check(f"{step}: the target registers by itself", wait(lambda: registrations() > before["registrations"], 90), "")
    time.sleep(journey.HEARTBEAT)
    target = rustdesk(TARGET, "--get-id")[1]
    journey.session(step, console, target, relay=False)
    journey.move(journey.NETWORK, journey.OTHER_NETWORK)
    journey.session(f"{step}, without a direct way", console, target, relay=True)
    journey.move(journey.OTHER_NETWORK, journey.NETWORK)


def add_release(console: Console, version: str) -> tuple[int, str]:
    try:
        console.call("POST", "/updates/releases", {"version": version})
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode()
    return 201, ""


def releases(console: Console) -> list[str]:
    return [row["version"] for row in console.call("GET", "/updates/releases")["items"]]


def main() -> int:
    step = sys.argv[1]
    check("the service answers", wait(journey.healthy, 90), "")
    console = Console(journey.URL, journey.ACCOUNT)
    if step == "before":
        STATE.write_text(json.dumps(look(console)))
    elif step in ("updated", "returned"):
        before, now = json.loads(STATE.read_text()), look(console)
        if step == "updated":
            old, new = before["version"], now["version"]
            same = [name for name in SERVICES if old["images"][name] == new["images"][name]]
            check("updated: every service but the database has another image", same == ["database"], same)
            check("updated: the database has the new migration", new["migration"] == old["migration"] + 1, new["migration"])
        else:
            check("returned: images and database are those from before", now["version"] == before["version"], now["version"]["migration"])
            # Going back ends all sessions.
            sign_in(CONTROLLER, "bob")
            # setup.sh makes the key for secrets with the mode 400, restore.sh with 600. Everything else stays.
            before["files"][SEALING_KEY][1] = stat.S_IFREG | 0o600
        different = [name for name in before["files"].keys() | now["files"].keys() if before["files"].get(name) != now["files"].get(name)]
        check(f"{step}: settings and keys are the same", not different, different)
        check(f"{step}: accounts, devices and records are the same", now["state"] == before["state"], "")
        works(step, console, before)
    elif step == "client-refused":
        code, text = add_release(console, CLIENT_VERSION)
        check("a changed client release is refused", 400 <= code < 500 and "was changed" in text and not releases(console), (code, text))
    elif step == "client-added":
        code, text = add_release(console, CLIENT_VERSION)
        check("the client release is accepted", code == 201 and releases(console) == [CLIENT_VERSION], (code, text))
        # hbbs starts anew when the server goes back.
        STATE.write_text(json.dumps(json.loads(STATE.read_text()) | {"registrations": registrations()}))
    elif step == "candidate-refused":
        version, reason = sys.argv[2:]
        code, text = add_release(console, version)
        check(f"the release candidate is refused: {reason}", 400 <= code < 500 and reason in text and version not in releases(console), (code, text))
    elif step == "candidate-added":
        code, text = add_release(console, sys.argv[2])
        check("the release candidate is accepted", code == 201 and sys.argv[2] in releases(console), (code, text))
    else:
        raise SystemExit(__doc__)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
