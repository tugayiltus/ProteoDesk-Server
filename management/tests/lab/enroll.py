"""Enroll and assign the lab machines with the stock client's own commands, against the real management service.

Usage: management.sh python3 enroll.py   Run after lab.sh up and configure.sh. A third machine is started for the check and
removed again.
"""

import json
import os
import pathlib
import subprocess
import sys
import urllib.error
import urllib.request

COMPOSE = ["docker", "compose", "-f", str(pathlib.Path(__file__).with_name("compose.yaml"))]
THIRD = "proteodesk-lab-third"
ADMIN = {"username": "root", "password": "synthetic-root-password"}
failures = []


def check(step: str, passed: bool, detail: object) -> None:
    print("ok  " if passed else "FAIL", step, "|", detail, flush=True)
    if not passed:
        failures.append(step)


class Console:
    def __init__(self, url: str, account: dict[str, str] = ADMIN) -> None:
        self.url, self.headers = url, {"Content-Type": "application/json"}
        with urllib.request.urlopen(self.request("POST", "/session", account)) as reply:
            self.headers["Cookie"] = reply.headers["Set-Cookie"].split(";")[0]
            self.headers["X-CSRF-Token"] = json.load(reply)["csrf_token"]

    def request(self, method: str, path: str, body: object = None) -> urllib.request.Request:
        data = None if body is None else json.dumps(body).encode()
        return urllib.request.Request(f"{self.url}/admin/v1{path}", data, self.headers, method=method)

    def call(self, method: str, path: str, body: object = None) -> dict:
        with urllib.request.urlopen(self.request(method, path, body)) as reply:
            return json.loads(reply.read() or b"{}")

    def devices(self) -> dict[str, dict]:
        """Every device, from all pages, so that a missing one is really missing."""
        devices: dict[str, dict] = {}
        for page in range(1, 1000):
            reply = self.call("GET", f"/devices?page={page}&page_size=100")
            devices |= {device["rustdesk_id"]: device for device in reply["items"]}
            if not reply["items"]:
                assert len(devices) == reply["total"]
                break
        return devices


def run_client(machine: list[str], *arguments: str) -> tuple[int, str]:
    """Run a command of the client of this machine, whichever that is."""
    done = subprocess.run([*machine, "lab-client", *arguments], capture_output=True, text=True, timeout=60, check=False)
    return done.returncode, done.stdout.strip()


rustdesk = run_client  # The name that ../installation/journey.py uses, whose clients are stock ones.


def main() -> int:
    console = Console(os.environ["API_URL"])
    # By container name: "compose exec" may pick the third machine, which is a container of the same service.
    first, second = (["docker", "exec", f"proteodesk-lab-{service}-1"] for service in ("target", "controller"))
    third = ["docker", "exec", THIRD]
    enroll = console.call("POST", "/tokens", {"name": "Lab setup", "scopes": ["enroll"], "days": 1})
    assign = console.call("POST", "/tokens", {"name": "Lab assignment", "scopes": ["assign", "address_books"], "days": 1})
    console.call("POST", "/device-groups", {"name": "Lab machines"})
    console.call("POST", "/address-books", {"name": "Lab book"})

    subprocess.run([*COMPOSE, "run", "-d", "--rm", "--no-deps", "--name", THIRD, "controller"], check=True, capture_output=True)
    try:
        subprocess.run([*third, "sh", "-c", "until rustdesk --option api-server http://api:21114 && [ -n \"$(rustdesk --get-id)\" ]; do sleep 1; done"], check=True, capture_output=True, timeout=60)
        ids = [run_client(machine, "--get-id")[1] for machine in (first, second, third)]
        check("three machines have different IDs", len(set(ids)) == 3 and all(ids), ids)
        before = console.devices()
        check("the machines are unknown at first", not set(ids) & set(before), len(before))

        for machine, name in ((first, "first"), (second, "second")):
            code, text = run_client(machine, "--deploy", "--token", enroll["token"])
            check(f"the {name} machine enrolls", code == 0 and "Device deployed" in text, (code, text))
        code, text = run_client(first, "--deploy", "--token", enroll["token"])
        check("enrolling again succeeds", code == 0, (code, text))
        code, text = run_client(second, "--deploy", "--token", enroll["token"], "--id", ids[0])
        check("the ID of another machine is refused", code == 6, (code, text))
        code, text = run_client(first, "--assign", "--token", enroll["token"], "--device_group_name", "Lab machines")
        check("an enrollment token assigns nothing", "does not have the scope" in text, (code, text))

        console.call("DELETE", f"/tokens/{enroll['id']}")
        code, text = run_client(third, "--deploy", "--token", enroll["token"])
        check("a revoked token enrolls no third machine", code == 1 and "expired or revoked" in text, (code, text))
        devices = console.devices()
        check("two machines are enrolled", [i in devices and devices[i]["enrolled"] for i in ids] == [True, True, False], len(devices))

        wanted = ["--user_name", "alice", "--device_group_name", "Lab machines", "--address_book_name", "Lab book", "--address_book_tag", "lab"]
        states = []
        for attempt in ("first", "second"):
            code, text = run_client(first, "--assign", "--token", assign["token"], *wanted)
            check(f"the {attempt} assignment succeeds", code == 0 and text.endswith("Done!"), (code, text))
            device = console.devices()[ids[0]]
            states.append((device["owner"], device["device_group"]["name"], console.call("GET", "/address-books?page_size=100")["items"]))
        check("the machine has its owner and group", states[0][:2] == ("alice", "Lab machines"), states[0][:2])
        check("repeating changes nothing", states[0] == states[1], "same owner, group and number of entries")
        code, text = run_client(first, "--assign", "--token", assign["token"], "--strategy_name", "Strict")
        check("an unsupported assignment is refused", "Nothing was changed" in text, (code, text))
    finally:
        subprocess.run(["docker", "rm", "-f", THIRD], check=True, capture_output=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
