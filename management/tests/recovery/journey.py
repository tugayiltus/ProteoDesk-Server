"""What people and devices do with the server before a backup and after a restore.

Usage: journey.py prepare|session|proof|token FOLDER
       journey.py login FOLDER [NAME PASSWORD-NUMBER]
       journey.py enroll|secret FOLDER [NAME]
"prepare" creates the accounts and the device and keeps in FOLDER what a browser, a device and an authenticator app keep.
"enroll" sets up a second factor. Each other step does one thing, prints the answer of the service and ends with 1 when
it does not work.
"""

import base64
import json
import pathlib
import subprocess
import sys
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import device_proof
from device_proof import ACCOUNT, DEVICE, DER_PREFIX_BYTES, call
from seed import totp

FACTOR = "factor"
# What happens to each after the backup is in run.sh. Each starts with the password of this number.
PEOPLE = {FACTOR: 2, "leaver": 3, "deleted": 2, "newpass": 2, "newapp": 2, "moved": 2, "demoted": 2}


def account(name: str, number: int) -> dict:
    return {"username": name, "password": f"synthetic password {number}"}


OTHER_DEVICES = {"disabled-device": "100000002", "deleted-device": "100000003", "rekeyed-device": "100000004", "regrouped-device": "100000005"}
SUSPENDED = account("suspended", 4)


def body(value: dict) -> bytes:
    return json.dumps(value).encode()


def done(answer: tuple[int, dict]) -> dict:
    if answer[0] >= 300:
        raise SystemExit(f"prepare: {answer}")
    return answer[1]


def cookie() -> str:
    jar = next(handler.cookiejar for handler in device_proof.console.handlers if isinstance(handler, urllib.request.HTTPCookieProcessor))
    return "; ".join(f"{one.name}={one.value}" for one in jar)


def sign_in(who: dict) -> dict[str, str]:
    return {"X-CSRF-Token": done(call("/admin/v1/session", body(who)))["csrf_token"]}


def enroll(folder: pathlib.Path, name: str) -> None:
    who = account(name, PEOPLE[name])
    csrf = sign_in(who)
    key = done(call("/admin/v1/me/second-factor", body({"password": who["password"]}), csrf))["key"]
    done(call("/admin/v1/me/second-factor/confirm", body({"code": totp(key)}), csrf))
    (folder / f"{name}.app").write_text(key)


def new_token(name: str, csrf: dict[str, str]) -> str:
    return done(call("/admin/v1/tokens", body({"name": name, "scopes": ["enroll"], "days": 1}), csrf))["token"]


def deploy(folder: pathlib.Path, name: str, number: str, token: str) -> tuple[int, dict]:
    der = subprocess.check_output(["openssl", "pkey", "-in", folder / name, "-pubout", "-outform", "DER"])
    machine = {"id": number, "uuid": f"synthetic-{name}", "pk": base64.b64encode(der[DER_PREFIX_BYTES:]).decode()}
    status, answer = call("/api/devices/deploy", body(machine), {"Authorization": f"Bearer {token}"})
    if status == 200 and answer != {"result": "OK"}:
        raise SystemExit(f"enrollment: {answer}")
    return status, answer


def prepare(folder: pathlib.Path, code: str) -> None:
    done(call("/admin/v1/setup", body(ACCOUNT | {"code": code})))
    csrf = sign_in(ACCOUNT)
    for name, number in PEOPLE.items():
        done(call("/admin/v1/users", body(account(name, number)), csrf))
    done(call("/admin/v1/users", body(SUSPENDED | {"is_admin": True}), csrf))
    token = new_token("Test", csrf)
    for key in ("other", "device", *OTHER_DEVICES):
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", folder / key], check=True)
    for name, number in {"device": DEVICE, **OTHER_DEVICES}.items():
        done(deploy(folder, name, number, token))
    enroll(folder, FACTOR)
    (folder / "token").write_text(new_token("Directory", sign_in(SUSPENDED)))
    sign_in(ACCOUNT)
    (folder / "cookie").write_text(cookie())


def secret(folder: pathlib.Path, name: str) -> tuple[int, dict]:
    step = call("/admin/v1/session", body(account(name, PEOPLE[name])))
    if step[1].get("step") != "code":
        return 0, {"error": "no code was asked"}
    # The code of the next step, because the service takes each code only once.
    code = totp((folder / f"{name}.app").read_text(), 1)
    return call("/admin/v1/session/code", body({"reference": step[1]["reference"], "code": code}))


def main() -> int:
    step, folder, more = sys.argv[1], pathlib.Path(sys.argv[2]), sys.argv[3:]
    if step == "prepare":
        prepare(folder, sys.stdin.read().strip())
        return 0
    if step == "enroll":
        enroll(folder, more[0])
        return 0
    if step == "login":
        status, answer = call("/admin/v1/session", body(account(more[0], int(more[1])) if more else ACCOUNT))
    elif step == "token":
        status, answer = deploy(folder, "device", DEVICE, (folder / "token").read_text())
    elif step == "session":
        status, answer = call("/admin/v1/session", None, {"Cookie": (folder / "cookie").read_text()})
    elif step == "secret":
        status, answer = secret(folder, more[0] if more else FACTOR)
    elif step == "proof":
        refused = device_proof.check(folder, folder / "other")[0]
        if refused != 401:
            raise SystemExit(f"proof: another key got {refused}")
        status, answer = device_proof.check(folder, folder / "device")
    else:
        raise SystemExit(__doc__)
    print(f"{step}: {status} {answer.get('error', '')}")
    return 0 if status == 200 else 1


if __name__ == "__main__":
    sys.exit(main())
