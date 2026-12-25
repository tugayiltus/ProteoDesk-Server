"""Prove a device key to the real management service, written from management/contracts/device-api.yaml alone.

Signs with the openssl command, so it shares no code with the service. Usage:
PROTEODESK_PUBLIC_ADDRESS=https://desk.example.test management/tools/with-service.sh python3 management/tests/device_proof.py
"""

import base64
import hashlib
import http.cookiejar
import json
import os
import pathlib
import struct
import subprocess
import tempfile
import urllib.error
import urllib.request

API = os.environ["API_URL"]
ADDRESS = os.environ["PROTEODESK_PUBLIC_ADDRESS"]
DEVICE = "100000001"
ACCOUNT = {"username": "root", "password": "synthetic password 1"}
BODY = b'{"version":"1.5.5"}'
# An Ed25519 public key in DER is 12 fixed bytes and then the key.
DER_PREFIX_BYTES = 12
console = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar(http.cookiejar.DefaultCookiePolicy(secure_protocols=("http", "https")))))


def call(path: str, body: bytes, headers: dict[str, str] | None = None) -> tuple[int, dict]:
    request = urllib.request.Request(API + path, body, {"Content-Type": "application/json"} | (headers or {}))
    try:
        with console.open(request) as response:
            return response.status, json.load(response)
    except urllib.error.HTTPError as error:
        return error.code, json.load(error)


def check(folder: pathlib.Path, key: pathlib.Path, address: str = ADDRESS) -> tuple[int, dict]:
    challenge = call("/api/devices/challenge", json.dumps({"id": DEVICE}).encode())[1]["challenge"]
    fields = [b"proteodesk-device-proof-v1", b"update-check", address.encode(), DEVICE.encode(), challenge.encode(), hashlib.sha256(BODY).digest()]
    message = folder / "message"
    message.write_bytes(b"".join(struct.pack(">I", len(field)) + field for field in fields))
    signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", message])
    headers = {"X-ProteoDesk-Device": DEVICE, "X-ProteoDesk-Challenge": challenge, "X-ProteoDesk-Signature": base64.b64encode(signature).decode()}
    return call("/api/devices/update-check", BODY, headers)


def expect(step: str, answer: object, wanted: object) -> None:
    print("ok  " if answer == wanted else "FAIL", step, flush=True)
    if answer != wanted:
        raise SystemExit(f"{step}: {answer} instead of {wanted}")


def main() -> None:
    expect("setup", call("/admin/v1/setup", json.dumps(ACCOUNT | {"code": os.environ["SETUP_CODE"]}).encode())[0], 201)
    csrf = {"X-CSRF-Token": call("/admin/v1/session", json.dumps(ACCOUNT).encode())[1]["csrf_token"]}
    token = call("/admin/v1/tokens", json.dumps({"name": "Test", "scopes": ["enroll"], "days": 1}).encode(), csrf)[1]["token"]
    with tempfile.TemporaryDirectory() as name:
        folder = pathlib.Path(name)
        for key in ("device", "other"):
            subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", folder / key], check=True)
        der = subprocess.check_output(["openssl", "pkey", "-in", folder / "device", "-pubout", "-outform", "DER"])
        machine = {"id": DEVICE, "uuid": "synthetic", "pk": base64.b64encode(der[DER_PREFIX_BYTES:]).decode()}
        expect("enrollment", call("/api/devices/deploy", json.dumps(machine).encode(), {"Authorization": f"Bearer {token}"}), (200, {"result": "OK"}))
        refused = (401, {"error": "The device proof is not valid"})
        expect("another key is refused", check(folder, folder / "other"), refused)
        expect("another address is refused", check(folder, folder / "device", "https://other.example.test"), refused)
        expect("the device key is accepted", check(folder, folder / "device"), (200, {"updates": "disabled", "mode": "disabled"}))


if __name__ == "__main__":
    main()
