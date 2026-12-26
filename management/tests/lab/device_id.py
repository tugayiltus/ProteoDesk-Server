"""Check that the built client on the target changes its ID, and that it survives a stop at each step of the change.

Usage: management.sh python3 device_id.py
Run after lab.sh up, build-client.sh, lab.sh built and configure.sh. Start from a new lab: hbbs keeps every ID that it gave out.
"""

import os
import subprocess
import sys
import time
import urllib.error
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor

import admission
from enroll import Console, check, failures, run_client
from strategy import ADDRESS, CONTROLLER, FILES, TARGET, restart, trust_certificate, wait

PROXY = ["docker", "exec", "-i", os.environ["LAB_PROXY"]]
CADDYFILE = "/etc/caddy/Caddyfile"
RESULT, PENDING = "/api/devices/result", "/api/devices/pending"
# The service never gets the report.
REPORT_LOST = f"handle {RESULT} {{\n respond 503\n}}"
# The service carries the report out, but the device hears of a failure.
ANSWER_LOST = f"handle {RESULT} {{\n reverse_proxy SERVICE {{\n  handle_response {{\n   respond 502\n  }}\n }}\n}}"
QUIET_SECONDS = 45
CONNECT_SECONDS = 10
# RegisterPk (id, uuid, pk) in a RendezvousMessage, as another device sends it. An answer without a result field means OK.
REGISTER_ELSEWHERE = """
import socket, sys
fields = (sys.argv[1].encode(), b"another-device", bytes(32))
body = b"".join(bytes([number << 3 | 2, len(field)]) + field for number, field in enumerate(fields, 1))
hbbs = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
hbbs.settimeout(5)
hbbs.sendto(bytes([15 << 3 | 2, len(body)]) + body, ("hbbs", 21116))
print(hbbs.recv(1024).hex())
"""
REGISTERED = "820100"


def compose(*arguments: str) -> None:
    subprocess.run([*FILES, *arguments], check=True, capture_output=True)


def requests(path: str) -> int:
    log = subprocess.run(["docker", "logs", os.environ["LAB_PROXY"]], check=True, capture_output=True, text=True)
    return (log.stdout + log.stderr).count(f'"uri":"{path}"')


def proxy(fault: str = "") -> None:
    """Serve the lab again with an access log, and with a fault on the way of the report."""
    original = subprocess.run([*PROXY, "printenv", "SITES"], check=True, capture_output=True, text=True).stdout
    service = original.split("reverse_proxy ")[1].split()[0]
    forward = f"reverse_proxy {service}\n"
    config = original.replace(forward, f"log\n{fault.replace('SERVICE', service)}\nhandle {{\n {forward}}}\n")
    load = f"cat > {CADDYFILE} && caddy reload --config {CADDYFILE}"
    subprocess.run([*PROXY, "sh", "-c", load], input=config, check=True, capture_output=True, text=True)


def current_id(machine: list[str] = TARGET) -> str:
    """Empty while the program starts."""
    lines = run_client(machine, "--get-id")[1].splitlines()
    return lines[-1] if lines else ""


def database(statement: str) -> str:
    command = ["docker", "exec", os.environ["POSTGRES_CONTAINER"], "psql", "-qAt", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", statement]
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout.strip()


def status(call: Callable[[], object]) -> int:
    """200 stands for every success."""
    try:
        call()
    except urllib.error.HTTPError as error:
        return error.code
    return 200


def main() -> int:
    console = Console(os.environ["API_URL"])
    token = console.call("POST", "/tokens", {"name": "Lab device ID", "scopes": ["enroll"], "days": 1})["token"]
    group = console.call("POST", "/device-groups", {"name": "ID lab"})["id"]
    proxy()
    trust_certificate()
    run_client(TARGET, "--option", "api-server", ADDRESS)
    devices = {}

    def enroll(name: str, machine: list[str]) -> None:
        code, text = run_client(machine, "--deploy", "--token", token)
        check(f"the {name} enrolls", code == 0 and "Device deployed" in text, (code, text))
        devices[name] = console.devices()[current_id(machine)]["id"]

    def ids(name: str = "target") -> dict:
        return console.call("GET", f"/devices/{devices[name]}/ids")

    def ask(new_id: str, name: str = "target") -> int:
        return status(lambda: console.call("POST", f"/devices/{devices[name]}/ids", {"id": new_id}))

    def moved(new_id: str) -> bool:
        device = console.devices().get(new_id, {})
        return ids()["waiting"] is None and device.get("id") == devices["target"] and current_id() == new_id

    enroll("target", TARGET)
    # A device that was enrolled while its client ran proves itself after the next start.
    restart()
    check("the target proves itself after a start", wait(lambda: console.devices()[current_id()]["verified"]), current_id())
    first = current_id()
    owner = console.call("GET", "/users?page=1&page_size=1")["items"][0]
    console.call("PATCH", f"/devices/{devices['target']}", {"device_group_id": group, "owner_id": owner["id"]})
    entry = database(f"UPDATE address_book_peers SET rustdesk_id = '{first}' WHERE ctid = (SELECT ctid FROM address_book_peers LIMIT 1) RETURNING book_id")
    before = console.devices()[first]

    register = [*TARGET, "python3", "-c", REGISTER_ELSEWHERE, "lab_taken_1"]
    answer = subprocess.run(register, check=True, capture_output=True, text=True).stdout.strip()
    check("another device holds an ID in hbbs", answer == REGISTERED, answer)
    code = ask("lab_taken_1")
    check("an ID that only hbbs knows can be requested", code == 200, code)
    check("hbbs refuses it and the change ends", wait(lambda: ids()["changes"][0]["state"] == "refused"), ids())
    check("the device keeps its ID", current_id() == first and first in console.devices(), current_id())

    enroll("controller", CONTROLLER)
    # A stock client never proves itself. Without this the service refuses it for that reason and nothing competes.
    database(f"UPDATE devices SET verified_at = now() WHERE id = '{devices['controller']}'")
    with ThreadPoolExecutor() as pool:
        answers = list(pool.map(lambda name: ask("lab_shared_1", name), devices))
    check("one of two changes to one ID wins", sorted(answers) == [200, 409], dict(zip(devices, answers)))
    if answers[0] == 200:
        check("the target won and carries it out", wait(lambda: moved("lab_shared_1")), ids())

    compose("stop", "target")
    check("a change is requested while the device is off", ask("lab_offline_1") == 200, ids()["waiting"])
    compose("start", "target")
    check("the device changes its ID after its start", wait(lambda: moved("lab_offline_1")), ids())

    # A stock client tries once, and the device needs a moment to come online under the new ID.
    logins, changed, tries = admission.logins(), time.monotonic(), []

    def connects() -> bool:
        admission.start(admission.CONTROLLER, "lab_offline_1")
        connected = admission.wait(lambda: admission.logins() > logins, CONNECT_SECONDS)
        tries.append((round(time.monotonic() - changed), admission.path(admission.CONTROLLER), admission.reason(admission.CONTROLLER)))
        return connected

    check("a stock client connects to the new ID", wait(connects), tries)
    admission.close(admission.CONTROLLER)

    compose("stop", "hbbs")
    asked, reported = requests(PENDING), requests(RESULT)
    ask("lab_nohbbs_1")
    check("the device asks again while hbbs is off", wait(lambda: requests(PENDING) >= asked + 2), requests(PENDING) - asked)
    unchanged = current_id() == "lab_offline_1" and ids()["waiting"] is not None and requests(RESULT) == reported
    check("it reports nothing and keeps its ID", unchanged, current_id())
    compose("start", "hbbs")
    check("the change goes on when hbbs is back", wait(lambda: moved("lab_nohbbs_1")), ids())

    for fault, new_id, name, held in (
        (REPORT_LOST, "lab_report_1", "the report", "lab_nohbbs_1"),
        (ANSWER_LOST, "lab_answer_1", "the answer to the report", "lab_answer_1"),
    ):
        old_id = current_id()
        proxy(fault)
        reported = requests(RESULT)
        ask(new_id)
        check(f"{name} is lost", wait(lambda: requests(RESULT) > reported), requests(RESULT) - reported)
        restart()
        wait(lambda: current_id() != "")
        in_service = held in console.devices()
        check("the device still has its old ID after a restart", current_id() == old_id and in_service, (current_id(), held))
        proxy()
        check("the change ends when the way is free", wait(lambda: moved(new_id)), ids())

    after = console.devices()["lab_answer_1"]
    kept = ("id", "owner", "device_group")
    check("record, owner and group stay", all(before[key] == after[key] for key in kept), {key: after[key] for key in kept})
    in_book = database(f"SELECT count(*) FROM address_book_peers WHERE book_id = '{entry}' AND rustdesk_id = 'lab_answer_1'")
    check("the address book names the new ID", in_book == "1", in_book)
    done = [change["new_id"] for change in ids()["changes"] if change["state"] == "done"]
    check("the history names every change once", len(done) == len(set(done)) and first in ids()["former"], ids()["former"])

    check("a former ID is not given to another device", ask("lab_offline_1", "controller") == 409, "409")
    path = f"/devices/{devices['target']}/ids/lab_offline_1"
    check("an administrator frees it", wait(lambda: status(lambda: console.call("DELETE", path)) == 200), path)
    time.sleep(QUIET_SECONDS)
    check("the device stays on its last ID", moved("lab_answer_1"), current_id())
    print("failed:", ", ".join(failures) if failures else "none")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
