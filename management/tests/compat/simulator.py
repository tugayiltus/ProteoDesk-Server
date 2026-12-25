"""Test double for the API the stock client expects. Not product code and not secure.

Prints its base URL. Standard library only, so it also runs in a bare Python container.
"""
import argparse
import json
import re
import secrets
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

DEFAULT_SESSION_SECONDS = 3600
UNAUTHORIZED = (401, {"error": "Not signed in"})
BAD_LOGIN = (401, {"error": "Wrong username or password"})
WRONG_SCOPE = (403, {"error": "This token may not do this"})
FORBIDDEN = (403, {"error": "No access to this address book"})


class State:
    def __init__(self, seed, legacy=False, any_device=False):
        self.users, self.registered = seed["users"], dict(seed["registered_devices"])
        self.sysinfo_ver = seed["sysinfo_ver"]
        self.api_tokens = {token: value["scopes"] for token, value in seed["api_tokens"].items() if value["seconds"]}
        self.legacy, self.any_device = legacy, any_device
        self.sessions, self.legacy_books = {}, {}
        self.providers, self.waiting = seed["providers"], {}

    def user_payload(self, name):
        return {"name": name, "display_name": name.title(), "status": 0 if self.users[name].get("disabled") else 1, "is_admin": False}

    def session_user(self, token):
        name, expires = self.sessions.get(token, (None, 0))
        if name is None or time.monotonic() >= expires or self.users[name].get("disabled"):
            return None
        return name

    def shared_books(self, name):
        rule = self.users[name].get("shared_book_rule")
        return [{"guid": "book-shared", "name": "Synthetic shared", "owner": "root", "rule": rule, "info": {"password": "synthetic-book-password"}}] if rule else []

    def devices(self, name):
        return [
            {"id": f"{name}-{n}", "info": {"username": name, "os": "Synthetic", "device_name": f"pc-{n}"}, "status": 1, "user": name, "user_name": name}
            for n in range(self.users[name]["devices"])
        ]


def page(rows, query):
    current, size = int(query["current"]), int(query["pageSize"])
    return 200, {"total": len(rows), "data": rows[(current - 1) * size : current * size]}


# Public handlers take (state, body, query). Body is None when it was empty or not a JSON object.

def login(state, body, _query):
    body = body or {}
    if body.get("type") == "email_code":
        return 401, {"error": "The code is wrong"}
    name = body.get("username")
    user = state.users.get(name)
    if user is None or user["password"] != body.get("password") or user.get("disabled"):
        return BAD_LOGIN
    if step := user.get("next_step"):
        return 200, {"type": "email_check", "tfa_type": step, "secret": secrets.token_urlsafe(16), "user": state.user_payload(name)}
    token = secrets.token_urlsafe(32)
    state.sessions[token] = (name, time.monotonic() + user.get("session_seconds", DEFAULT_SESSION_SECONDS))
    return 200, {"type": "access_token", "access_token": token, "user": state.user_payload(name)}


def sysinfo(state, body, _query):
    body = body or {}
    if state.any_device:
        state.registered.setdefault(body.get("id"), body.get("uuid"))
    known = state.registered.get(body.get("id"))
    if known is None:
        return 200, "ID_NOT_FOUND"
    return 200, "SYSINFO_UPDATED" if known == body.get("uuid") else "UUID_MISMATCH"


def deploy(state, body, scopes):
    if "enroll" not in scopes:
        return WRONG_SCOPE
    body = body or {}
    if not all(body.get(key) for key in ("id", "uuid", "pk")):
        return 200, {"result": "INVALID_INPUT"}
    known = state.registered.setdefault(body["id"], body["uuid"])
    return 200, {"result": "OK" if known == body["uuid"] else "ID_TAKEN"}


def assign(state, body, scopes):
    body = dict(body or {})
    device, uuid = body.pop("id", None), body.pop("uuid", None)
    owner, group = body.pop("user_name", None), body.pop("device_group_name", None)
    book = {key: body.pop(f"address_book_{key}", None) for key in ("name", "tag", "alias", "note")}
    changes_device = owner is not None or group is not None
    if body or not (changes_device or book["name"]):
        return 400, {"error": "Nothing to assign or an unsupported field"}
    if (changes_device and "assign" not in scopes) or (book["name"] and "address_books" not in scopes):
        return WRONG_SCOPE
    if changes_device and device not in state.registered:
        return 404, {"error": "Unknown device"}
    if uuid not in (None, state.registered.get(device, uuid)):
        return 409, {"error": "This ID belongs to another machine"}
    if (owner and owner not in state.users) or group or book["name"] not in (None, "Synthetic shared"):
        return 404, {"error": "Unknown name"}
    return 200, ""


API_TOKEN = {("POST", "/api/devices/deploy"): deploy, ("POST", "/api/devices/cli"): assign}

def start_provider(state, body, _query):
    if not body or not all(isinstance(body.get(key), str) and body[key] for key in ("op", "id", "uuid")):
        return 400, {"error": "The request is not valid"}
    if body["op"] not in state.providers:
        return 404, {"error": "There is no such provider"}
    code = secrets.token_hex(16)
    state.waiting[code] = body["id"], body["uuid"]
    return 200, {"code": code, "url": "https://provider.example.test/authorize"}


def ask_provider(state, _body, query):
    """Nobody confirms a sign-in here, so it waits forever."""
    if state.waiting.get(query.get("code")) != (query.get("id"), query.get("uuid")):
        return 401, {"error": "The sign-in is over"}
    return 200, {"error": "No authed oidc is found"}


PUBLIC = {
    ("GET", "/api/login-options"): lambda state, *_: (200, [f"oidc/{name}" for name in state.providers]),
    ("POST", "/api/oidc/auth"): start_provider,
    ("GET", "/api/oidc/auth-query"): ask_provider,
    ("POST", "/api/login"): login,
    ("POST", "/api/sysinfo"): sysinfo,
    ("POST", "/api/sysinfo_ver"): lambda state, *_: (200, state.sysinfo_ver),
    ("POST", "/api/heartbeat"): lambda *_: (200, {}),
    ("POST", "/api/audit/conn"): lambda *_: (200, ""),
    ("POST", "/api/audit/file"): lambda *_: (200, ""),
    ("POST", "/api/audit/alarm"): lambda *_: (200, ""),
}


# Signed-in handlers take (state, user, body, query).

def save_legacy_book(state, user, body, _query):
    state.legacy_books[user] = body["data"]
    return 200, ""


def read_legacy_book(state, user, _body, _query):
    data = state.legacy_books.get(user)
    return 200, None if data is None else {"data": data}


SIGNED_IN = {
    ("POST", "/api/currentUser"): lambda state, user, *_: (200, state.user_payload(user)),
    ("GET", "/api/users"): lambda state, user, _body, query: page([state.user_payload(user)], query),
    ("GET", "/api/peers"): lambda state, user, _body, query: page(state.devices(user), query),
    ("GET", "/api/device-group/accessible"): lambda _state, _user, _body, query: page([], query),
}
MODERN_BOOKS = {
    ("POST", "/api/ab/settings"): lambda *_: (200, {"max_peer_one_ab": 0}),
    ("POST", "/api/ab/personal"): lambda _state, user, *_: (200, {"guid": f"book-{user}"}),
    ("POST", "/api/ab/shared/profiles"): lambda state, user, _body, query: page(state.shared_books(user), query),
}
LEGACY_BOOKS = {("GET", "/api/ab"): read_legacy_book, ("POST", "/api/ab"): save_legacy_book}


def book_content(state, user, path, query):
    tags = re.fullmatch(r"/api/ab/tags/([^/]+)", path)
    book = tags.group(1) if tags else query.get("ab")
    if book not in {f"book-{user}", *(shared["guid"] for shared in state.shared_books(user))}:
        return FORBIDDEN
    if tags:
        return 200, [{"name": "lab", "color": 4278190335}]
    if book == "book-shared":
        return page([{"id": "100000002", "alias": "Shared", "password": "synthetic-device-password"}], query)
    entries = [{"id": "100000001", "alias": "Lab", "tags": ["lab"], "platform": "Linux", "hash": "synthetic-hash"}] if state.users[user].get("book") else []
    return page(entries, query)


def dispatch(state, method, path, query, body, token):
    if handler := PUBLIC.get((method, path)):
        return handler(state, body, query)
    if handler := API_TOKEN.get((method, path)):
        scopes = state.api_tokens.get(token)
        return UNAUTHORIZED if scopes is None else handler(state, body, scopes)
    routes = SIGNED_IN | (LEGACY_BOOKS if state.legacy else MODERN_BOOKS)
    is_book = not state.legacy and method == "POST" and re.fullmatch(r"/api/ab/(peers|tags/[^/]+)", path)
    handler = routes.get((method, path))
    if handler is None and not is_book and path != "/api/logout":
        return 404, ""
    user = state.session_user(token)
    if user is None:
        return UNAUTHORIZED
    if path == "/api/logout":
        del state.sessions[token]
        return 200, ""
    return book_content(state, user, path, query) if is_book else handler(state, user, body, query)


class Handler(BaseHTTPRequestHandler):
    state: State
    capture: Path | None = None

    def handle_request(self):
        url = urlsplit(self.path)
        raw = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        try:
            body = json.loads(raw) if raw else None
        except ValueError:
            body = None
        if not isinstance(body, dict):
            body = None
        query = {key: values[0] for key, values in parse_qs(url.query).items()}
        token = (self.headers.get("Authorization") or "").removeprefix("Bearer ")
        status, reply = dispatch(self.state, self.command, url.path, query, body, token)
        if self.capture:
            entry = {"method": self.command, "path": url.path, "content_type": self.headers.get("Content-Type"),
                     "authorization": bool(token), "body": raw.decode(errors="replace"), "status": status}
            with self.capture.open("a") as out:
                out.write(json.dumps(entry) + "\n")
        is_text = isinstance(reply, str)
        payload = reply.encode() if is_text else json.dumps(reply).encode()
        self.send_response(status)
        self.send_header("Content-Type", "text/plain" if is_text else "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    do_GET = do_POST = do_PUT = do_DELETE = handle_request

    def log_message(self, *_args):
        """Requests go to the capture file only."""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=21114)
    parser.add_argument("--seed", type=Path, default=None)
    parser.add_argument("--legacy", action="store_true", help="answer 404 for the newer address book routes")
    parser.add_argument("--any-device", action="store_true", help="lab only: accept unknown devices")
    parser.add_argument("--capture", type=Path, help="append raw requests to this file")
    args = parser.parse_args()
    seed_path = args.seed or Path(__file__).parents[2] / "contracts/fixtures/seed.json"
    seed = json.loads(seed_path.read_text())
    Handler.state = State(seed, args.legacy, args.any_device)
    Handler.capture = args.capture
    server = ThreadingHTTPServer((args.host, args.port), Handler)
    print(f"http://{args.host}:{server.server_address[1]}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
