"""The management service as an administrator uses it.

Usage: service.py setup CODE | user NAME | token | devices
"""

import json
import sys
import urllib.request

API = "http://127.0.0.1:21114/admin/v1"
ADMIN = {"username": "root", "password": "synthetic-root-password"}


def call(method: str, path: str, body: object = None, headers: dict[str, str] | None = None) -> tuple[dict, str]:
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(API + path, data, {"Content-Type": "application/json"} | (headers or {}), method=method)
    with urllib.request.urlopen(request, timeout=30) as reply:
        return json.loads(reply.read() or b"{}"), reply.headers["Set-Cookie"] or ""


def signed_in() -> dict[str, str]:
    body, cookie = call("POST", "/session", ADMIN)
    return {"Cookie": cookie.split(";")[0], "X-CSRF-Token": body["csrf_token"]}


def main() -> None:
    command = sys.argv[1]
    if command == "setup":
        call("POST", "/setup", ADMIN | {"code": sys.argv[2]})
    elif command == "user":
        call("POST", "/users", {"username": sys.argv[2], "password": ADMIN["password"]}, signed_in())
    elif command == "token":
        print(call("POST", "/tokens", {"name": "Move", "scopes": ["enroll"], "days": 1}, signed_in())[0]["token"])
    elif command == "devices":
        headers = signed_in()
        page = 1
        while items := call("GET", f"/devices?page={page}&page_size=100", headers=headers)[0]["items"]:
            for device in items:
                print(device["rustdesk_id"], device["owner"], device["enrolled"], device["verified"], device["device_group"])
            page += 1
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
