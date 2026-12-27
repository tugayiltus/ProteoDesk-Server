"""Sign in through a real Keycloak: this script is the browser, and the stock client waits in its window.

Run after lab.sh up and configure.sh: [PICTURES=folder] management.sh python3 keycloak.py
Keycloak runs in a container of its own on a free port of this machine, with the certificate of the test provider.
"""
import html
import http.client
import io
import json
import os
import re
import socket
import ssl
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlencode, urljoin, urlsplit

sys.path.insert(0, str(Path(__file__).parents[1]))
from admission import CONTROLLER, SEED, SETTINGS, sh, wait
from enroll import Console, check, failures
from window import ADDRESS_BOOK, OPEN_LOGIN, click, database, picture, signed_in, window

IMAGE = "quay.io/keycloak/keycloak:26.8.2@sha256:8671e6d0c04be1cbad611282a4f01180c548af08a2b028686b00245e90c24406"
PUBLIC_ADDRESS = os.environ["PROTEODESK_PUBLIC_ADDRESS"]
AUTHORITY = os.environ["PROTEODESK_PROVIDER_CA_FILE"]
CLIENT, SECRET, PASSWORD = "proteodesk", "synthetic-client-secret", "synthetic-ada-password"
OPENED = "/tmp/opened-address"
START_SECONDS = 180
SESSION_HOURS = 12
# The button for the only provider in the sign-in window of the client.
PROVIDER_BUTTON = (640, 525)
# What the computer of the person does with a web address: here it is only noted.
HANDLER = f"""mkdir -p ~/.local/share/applications ~/.config
printf '#!/bin/sh\\nprintf %%s "$1" > {OPENED}\\n' > /usr/local/bin/note-address
chmod +x /usr/local/bin/note-address
ln -sf note-address /usr/local/bin/xdg-open
printf '[Desktop Entry]\\nType=Application\\nName=Browser\\nExec=/usr/local/bin/note-address %%u\\nMimeType=x-scheme-handler/https;\\n' \
  > ~/.local/share/applications/note.desktop
printf '[Default Applications]\\nx-scheme-handler/https=note.desktop\\n' > ~/.config/mimeapps.list
rm -f {OPENED}"""


def realm() -> dict:
    mapper = {
        "name": "groups",
        "protocol": "openid-connect",
        "protocolMapper": "oidc-group-membership-mapper",
        "config": {"claim.name": "groups", "full.path": "false", "id.token.claim": "true"},
    }
    return {
        "realm": "lab",
        "enabled": True,
        "groups": [{"name": "staff"}],
        "clients": [
            {
                "clientId": CLIENT,
                "secret": SECRET,
                "redirectUris": [f"{PUBLIC_ADDRESS}/admin/v1/oidc/callback"],
                "attributes": {"pkce.code.challenge.method": "S256"},
                "protocolMappers": [mapper],
            }
        ],
        "users": [
            {
                "username": "ada",
                "enabled": True,
                "firstName": "Ada",
                "lastName": "Example",
                "email": "ada@example.com",
                "emailVerified": True,
                "groups": ["staff"],
                "credentials": [{"type": "password", "value": PASSWORD}],
            }
        ],
    }


class Browser:
    """Follows redirects and keeps cookies. The public address of the service leads to its local port."""

    def __init__(self) -> None:
        self.cookies: dict[tuple[str, str], str] = {}
        self.trust = ssl.create_default_context(cafile=AUTHORITY)

    def send(self, method: str, address: str, body: str | None = None, kind: str = "application/json") -> tuple[int, str, str]:
        """Returns the status, the address that the answer leads to, and the body."""
        parts = urlsplit(address)
        if address.startswith(PUBLIC_ADDRESS):
            connection = http.client.HTTPConnection(urlsplit(os.environ["API_URL"]).netloc, timeout=30)
        else:
            connection = http.client.HTTPSConnection(parts.netloc, timeout=30, context=self.trust)
        kept = "; ".join(f"{name}={value}" for (host, name), value in self.cookies.items() if host == parts.netloc)
        connection.request(method, f"{parts.path}?{parts.query}", body, {"Content-Type": kind, "Cookie": kept})
        reply = connection.getresponse()
        for cookie in reply.headers.get_all("Set-Cookie") or []:
            name, value = cookie.split(";")[0].split("=", 1)
            self.cookies[parts.netloc, name] = value
        return reply.status, urljoin(address, reply.getheader("Location", "")), reply.read().decode()

    def service(self, method: str, path: str, body: object = None) -> tuple[int, dict]:
        status, _, answer = self.send(method, f"{PUBLIC_ADDRESS}/admin/v1{path}", None if body is None else json.dumps(body))
        return status, json.loads(answer or "{}")

    def sign_in(self, address: str) -> str:
        """Fills in the page of Keycloak and returns the page of the console at the end."""
        _, _, page = self.send("GET", address)
        form = html.unescape(re.search(r'<form[^>]*action="([^"]+)"', page)[1])
        fields = urlencode({"username": "ada", "password": PASSWORD, "credentialId": ""})
        status, back, page = self.send("POST", form, fields, "application/x-www-form-urlencoded")
        assert status == 302 and back.startswith(PUBLIC_ADDRESS), (status, re.sub(r"<[^>]+>|\s+", " ", page)[:500])
        _, end, _ = self.send("GET", back)
        return end.removeprefix(PUBLIC_ADDRESS)


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def docker(*arguments: str, data: bytes | None = None) -> str:
    return subprocess.run(["docker", *arguments], input=data, capture_output=True, check=True).stdout.decode().strip()


def files() -> bytes:
    """What Keycloak needs, as an archive. Docker does not share the temporary folders of this machine."""
    certificates, archive = Path(AUTHORITY).parent, io.BytesIO()
    contents = {
        "lab/certificate.pem": (certificates / "certificate.pem").read_bytes(),
        "lab/key.pem": (certificates / "key.pem").read_bytes(),
        "opt/keycloak/data/import/realm.json": json.dumps(realm()).encode(),
    }
    with tarfile.open(fileobj=archive, mode="w") as tar:
        for name, content in contents.items():
            entry = tarfile.TarInfo(name)
            # The program in the container is another user. The key belongs only to this run.
            entry.size, entry.mode = len(content), 0o644
            tar.addfile(entry, io.BytesIO(content))
    return archive.getvalue()


def start_keycloak() -> tuple[str, str]:
    port = free_port()
    options = ["--https-certificate-file=/lab/certificate.pem", "--https-certificate-key-file=/lab/key.pem", f"--hostname=https://localhost:{port}"]
    container = docker("create", "--memory", "1g", "-p", f"127.0.0.1:{port}:8443", IMAGE, "start-dev", "--import-realm", *options)
    docker("cp", "-", f"{container}:/", data=files())
    docker("start", container)
    return container, f"https://localhost:{port}/realms/lab"


def answers(issuer: str) -> bool:
    try:
        with urllib.request.urlopen(f"{issuer}/.well-known/openid-configuration", context=ssl.create_default_context(cafile=AUTHORITY)) as reply:
            return json.load(reply)["issuer"] == issuer
    except OSError:
        return False


def main() -> int:
    container, issuer = start_keycloak()
    try:
        return run(container, issuer)
    finally:
        docker("rm", "-f", container)


def run(container: str, issuer: str) -> int:
    ready = wait(lambda: answers(issuer), START_SECONDS)
    check("Keycloak answers with its own issuer", ready, issuer)
    if not ready:
        print(docker("logs", "--tail", "20", container))
        return 1
    root = Console(os.environ["API_URL"])
    for provider in root.call("GET", "/providers")["items"]:
        root.call("DELETE", f"/providers/{provider['id']}")
    group = root.call("POST", "/user-groups", {"name": "Staff of Keycloak"})["id"]
    settings = {
        "name": "Keycloak", "issuer": issuer, "client_id": CLIENT, "secret": SECRET, "sign_up": True, "checks_factor": False,
        "groups": [{"name": "staff", "user_group_id": group}],
    }
    root.call("POST", "/providers", settings)

    person = Browser()
    end = person.sign_in(person.service("POST", "/oidc/start", {"provider": "Keycloak"})[1]["url"])
    waiting = person.service("GET", "/oidc/pending")[1]
    status, session = person.service("POST", "/oidc/confirm", {"flow": waiting.get("flow", "")})
    user = session.get("user", {})
    check("the console opens with the account of Keycloak", (end, status, user.get("username")) == ("/external/", 200, "ada"), (end, status))
    check("the account is ordinary and has its display name", (user.get("is_admin"), user.get("display_name")) == (False, "Ada Example"), user)
    sign_ins = "SELECT count(DISTINCT s.authenticated_at) FROM sessions s JOIN users u ON u.id = s.user_id WHERE u.username = 'ada'"
    status, back, _ = person.send("GET", person.service("POST", "/oidc/start", {"provider": "Keycloak"})[1]["url"])
    person.send("GET", back)
    person.service("POST", "/oidc/confirm", {"flow": person.service("GET", "/oidc/pending")[1].get("flow", "")})
    check("Keycloak opens a further session without the password, with the time of the first sign-in", (status, database(sign_ins)) == (302, "1"), status)
    # Keycloak gives the time of a sign-in in whole seconds, so a second one needs a new second to be told apart.
    time.sleep(1.1)
    end = person.sign_in(person.service("POST", "/oidc/start", {"fresh": "Keycloak"})[1]["url"])
    person.service("POST", "/oidc/confirm", {"flow": person.service("GET", "/oidc/pending")[1].get("flow", "")})
    check("Keycloak asks for the password again for a fresh sign-in", (end, database(sign_ins)) == ("/external/", "2"), end)
    member = database("SELECT count(*) FROM user_group_members m JOIN users u ON u.id = m.user_id WHERE u.username = 'ada'")
    check("the group of Keycloak gives the membership", member == "1", member)

    sh(CONTROLLER, f"pkill -fx '(.*/)?rustdesk'; sed -i '/^access_token/d' {SETTINGS}; {HANDLER}")
    window("nohup rustdesk >/tmp/gui.log 2>&1 & sleep 12")
    click(ADDRESS_BOOK)
    click(OPEN_LOGIN)
    picture("providers")
    click(PROVIDER_BUTTON)
    opened = wait(lambda: bool(sh(CONTROLLER, f"cat {OPENED} 2>/dev/null")))
    picture("waiting")
    address = sh(CONTROLLER, f"cat {OPENED} 2>/dev/null")
    check("the stock client opens the page of Keycloak", opened and address.startswith(issuer), address.split("?")[0])
    if not opened:
        return 1
    other = Browser()
    end = other.sign_in(address)
    _, pending = other.service("GET", "/oidc/pending")
    known = sh(CONTROLLER, "rustdesk --get-id").split()[-1]
    device = pending.get("device") or {}
    check("the page names the waiting device", (end, device.get("id")) == ("/external/", known), device)
    window("sleep 3")
    check("the client has no session before the confirmation", not signed_in(), "")
    status, _ = other.service("POST", "/oidc/confirm", {"flow": pending.get("flow", "")})
    check("the client is signed in after the confirmation", status == 200 and wait(signed_in), status)
    window("sleep 2")
    picture("signed-in")
    hours = database(
        "SELECT round(extract(epoch FROM s.expires_at - s.created_at) / 3600) FROM sessions s JOIN users u ON u.id = s.user_id "
        "WHERE u.username = 'ada' AND s.kind = 'client'"
    )
    check("its session ends after 12 hours", hours == str(SESSION_HOURS), hours)

    docker("stop", container)
    status, reply = Browser().service("POST", "/oidc/start", {"provider": "Keycloak"})
    check("without Keycloak its sign-in reports that", status == 503, reply)
    local = Console(os.environ["API_URL"], {"username": "bob", "password": SEED["users"]["bob"]["password"]})
    check("without Keycloak a local account signs in", local.call("GET", "/session")["user"]["username"] == "bob", "")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
