"""Create the accounts of the contract test seed through the console API and print SQL for the rest.

Usage: seed.py BASE_URL SETUP_CODE
"""
import base64
import hmac
import http.client
import json
import os
import re
import sys
import time
from pathlib import Path
from urllib.parse import urlsplit

SEED = json.loads((Path(__file__).resolve().parents[1] / "contracts/fixtures/seed.json").read_text())
ADMIN = {"username": "root", "password": "synthetic-root-password"}
# The folder of the test mail server and the test provider: see with-service.sh.
MAILBOX = Path(os.environ["MAILBOX"])


def totp(key, later=0):
    """The code of an authenticator app (RFC 6238), now or some steps later. A code works only once."""
    tag = hmac.digest(base64.b32decode(key), (int(time.time() // 30) + later).to_bytes(8), "sha1")
    offset = tag[-1] & 15
    return f"{(int.from_bytes(tag[offset:offset + 4]) & 0x7FFFFFFF) % 1_000_000:06}"


def sent_code(address):
    """The six digits in the last message that the test mail server took for this address."""
    return re.search(r"^\d{6}\r?$", (MAILBOX / address).read_text(), re.MULTILINE)[0].strip()


def main(base_url, code):
    connection = http.client.HTTPConnection(urlsplit(base_url).netloc, timeout=20)
    headers = {"Content-Type": "application/json"}

    def call(method, path, body, prefix="/admin/v1"):
        connection.request(method, prefix + path, json.dumps(body), headers)
        response = connection.getresponse()
        reply = response.read()
        if response.status >= 300:
            raise SystemExit(f"{method} {path}: {response.status} {reply.decode()}")
        return response, json.loads(reply or b"null")

    call("POST", "/setup", {"code": code, **ADMIN})
    response, session = call("POST", "/session", ADMIN)
    headers["Cookie"] = response.getheader("Set-Cookie").split(";")[0]
    headers["X-CSRF-Token"] = session["csrf_token"]

    mail = {"host": "localhost", "port": int((MAILBOX / "port").read_text()), "security": "tls", "sender": "desk@example.com"}
    call("PUT", "/mail", mail)

    for name in SEED["providers"]:
        issuer = f"https://localhost:{(MAILBOX / 'provider-port').read_text()}"
        call("POST", "/providers", {
            "name": name, "issuer": issuer, "client_id": "synthetic", "secret": "synthetic", "sign_up": True, "checks_factor": False, "groups": [],
        })

    for token, value in SEED["api_tokens"].items():
        # The service makes its own random tokens, so the known ones go into the test database.
        print(
            "INSERT INTO api_tokens (id, name, token_hash, user_id, scopes, expires_at) "
            f"SELECT gen_random_uuid(), '{token}', sha256('{token}'), id, '{{{','.join(value['scopes'])}}}', "
            f"now() + interval '{value['seconds']} seconds' FROM users WHERE username = 'root';"
        )
    call("PUT", "/saved-passwords", {"personal": True, "shared": True})
    shared = call("POST", "/address-books", {"name": "Synthetic shared"})[1]["id"]
    call("PUT", f"/address-books/{shared}/password", {"password": "synthetic-book-password"})
    [(device, uuid)] = SEED["registered_devices"].items()
    for name, user in SEED["users"].items():
        account = call("POST", "/users", {"username": name, "password": user["password"]})[1]
        if user.get("disabled"):
            call("PATCH", f"/users/{account['id']}", {"disabled": True})
        if rule := user.get("shared_book_rule"):
            call("PUT", f"/address-books/{shared}/shares", {"username": name, "rule": ["read", "write", "full"][rule - 1]})
        more = user["devices"]
        if name == "alice":
            more -= 1  # Signing in registers this one.
            login = {"username": name, "password": user["password"], "id": device, "uuid": uuid}
            token = call("POST", "/login", login, "/api")[1]["access_token"]
            headers["Authorization"] = f"Bearer {token}"
            book = call("POST", "/ab/personal", {}, "/api")[1]["guid"]
            call("POST", f"/ab/tag/add/{book}", {"name": "office", "color": 1}, "/api")
            call("POST", f"/ab/peer/add/{shared}", {"id": "100000002", "alias": "Shared", "password": "synthetic-device-password"}, "/api")
            call("POST", f"/ab/peer/add/{book}", {"id": device, "alias": "synthetic", "tags": ["office"], "hash": "synthetic-hash"}, "/api")
        print(
            "INSERT INTO devices (id, rustdesk_id, uuid, owner_id) SELECT gen_random_uuid(), "
            f"'{name}-' || n, 'synthetic', '{account['id']}' FROM generate_series(1, {more}) n;"
        )
        if name == "alice":
            # A device group with only her own devices adds names to the answers and changes no count.
            members = call("POST", "/user-groups", {"name": "Synthetic people"})[1]["id"]
            devices = call("POST", "/device-groups", {"name": "Synthetic devices"})[1]["id"]
            call("PUT", f"/user-groups/{members}/members/{account['id']}", None)
            call("PUT", f"/device-groups/{devices}/user-groups/{members}", None)
            print(f"UPDATE devices SET device_group_id = '{devices}' WHERE owner_id = '{account['id']}';")
        if "next_step" in user:
            administrator = dict(headers)
            response, session = call("POST", "/session", {"username": name, "password": user["password"]})
            headers["Cookie"] = response.getheader("Set-Cookie").split(";")[0]
            headers["X-CSRF-Token"] = session["csrf_token"]
            if user["next_step"] == "tfa_check":
                key = call("POST", "/me/second-factor", {"password": user["password"]})[1]["key"]
                call("POST", "/me/second-factor/confirm", {"code": totp(key)})
            else:
                address = f"{name}@example.com"
                step = call("POST", "/me/email", {"password": user["password"], "address": address})[1]
                call("POST", "/me/email/confirm", {"reference": step["reference"], "code": sent_code(address)})
            headers.update(administrator)
        if "session_seconds" in user:
            # The service has no option for this, so the test database shortens the session.
            print(
                "CREATE FUNCTION expire() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.expires_at = now(); RETURN NEW; END $$;"
                "CREATE TRIGGER expire BEFORE INSERT ON sessions FOR EACH ROW "
                f"WHEN (NEW.user_id = '{account['id']}') EXECUTE FUNCTION expire();"
            )


if __name__ == "__main__":
    main(*sys.argv[1:])
