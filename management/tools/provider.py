#!/usr/bin/env python3
"""An OpenID Connect provider for tests in a browser. Whoever types a name is that person.

Usage: provider.py <folder with certificate.pem and key.pem>
Writes the port to <folder>/provider-port when it is ready. The certificate has to name localhost.
"""

import base64
import hashlib
import html
import json
import pathlib
import secrets
import ssl
import subprocess
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, urlencode, urlsplit

FOLDER = pathlib.Path(sys.argv[1])
KEY = str(FOLDER / "key.pem")
EXPONENT = b"\x01\x00\x01"
LIFETIME = 300
PAGE = """<!doctype html><html lang="en"><title>Test provider</title><form method="post" action="/choose">
<input type="hidden" name="request" value="{}">
<label>Name <input name="person"></label> <label>Groups <input name="groups"></label> 
<label>Minutes since the sign-in <input name="minutes"></label> <button>Continue</button></form>"""


def openssl(*arguments, data=None):
    return subprocess.run(["openssl", *arguments], input=data, capture_output=True, check=True).stdout


def text(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def signed(claims):
    parts = [text(json.dumps(part).encode()) for part in ({"alg": "RS256", "kid": "1"}, claims)]
    message = ".".join(parts)
    return f"{message}.{text(openssl('dgst', '-sha256', '-sign', KEY, data=message.encode()))}"


class Provider(BaseHTTPRequestHandler):
    issuer = ""
    modulus = b""
    codes = {}

    def do_GET(self):
        address = urlsplit(self.path)
        if address.path == "/.well-known/openid-configuration":
            self.reply_json({
                "issuer": self.issuer,
                "authorization_endpoint": f"{self.issuer}/authorize",
                "token_endpoint": f"{self.issuer}/token",
                "jwks_uri": f"{self.issuer}/keys",
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"],
            })
        elif address.path == "/keys":
            key = {"kty": "RSA", "alg": "RS256", "use": "sig", "kid": "1", "n": text(self.modulus), "e": text(EXPONENT)}
            self.reply_json({"keys": [key]})
        elif address.path == "/authorize":
            self.reply(200, PAGE.format(html.escape(address.query)).encode(), "text/html")
        else:
            self.reply(404)

    def do_POST(self):
        form = dict(parse_qsl(self.rfile.read(int(self.headers["Content-Length"])).decode()))
        if self.path == "/choose":
            request = dict(parse_qsl(form["request"]))
            code = secrets.token_hex(16)
            self.codes[code] = request, form["person"], form.get("groups", ""), self.signed_in(request, form)
            self.send_response(303)
            back = urlencode({"code": code, "state": request["state"]})
            self.send_header("Location", f"{request['redirect_uri']}?{back}")
            self.end_headers()
        elif self.path == "/token":
            request, person, groups, signed_in = self.codes.pop(form["code"])
            if text(hashlib.sha256(form["code_verifier"].encode()).digest()) != request["code_challenge"]:
                self.reply_json({"error": "invalid_grant"}, 400)
                return
            now = int(time.time())
            token = signed({
                "iss": self.issuer, "aud": request["client_id"], "sub": f"subject of {person}", "iat": now, "exp": now + LIFETIME,
                "nonce": request["nonce"], "preferred_username": person, "name": person.title(), "groups": groups.split(),
                "auth_time": signed_in,
            })
            self.reply_json({"access_token": "synthetic", "token_type": "Bearer", "id_token": token})
        else:
            self.reply(404)

    @staticmethod
    def signed_in(request, form):
        """The typed time counts only when the service accepts a sign-in from before."""
        if request.get("prompt") == "login" and request.get("max_age") == "0":
            return int(time.time())
        return int(time.time()) - 60 * int(form.get("minutes") or 0)

    def reply_json(self, value, status=200):
        self.reply(status, json.dumps(value).encode(), "application/json")

    def reply(self, status, body=b"", kind="text/plain"):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        """Requests are not news."""


def main():
    modulus = openssl("rsa", "-in", KEY, "-noout", "-modulus").decode().strip().removeprefix("Modulus=")
    server = ThreadingHTTPServer(("127.0.0.1", 0), Provider)
    context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
    context.load_cert_chain(FOLDER / "certificate.pem", KEY)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    Provider.issuer = f"https://localhost:{server.server_port}"
    Provider.modulus = bytes.fromhex(modulus)
    (FOLDER / "provider-port").write_text(str(server.server_port))
    server.serve_forever()


if __name__ == "__main__":
    main()
