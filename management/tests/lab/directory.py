"""Sign in with a name of a real OpenLDAP, through TLS, in the window of the stock client.

Run after lab.sh up and configure.sh: [PICTURES=folder] management.sh python3 directory.py
OpenLDAP runs in a container of its own on a free port of this machine, with the certificate of the test servers.
"""
import os
import subprocess
import sys
import urllib.error
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parents[1]))
from admission import CONTROLLER, SETTINGS, sh, wait
from enroll import Console, check, failures
from keycloak import docker, free_port
from window import ADDRESS_BOOK, OPEN_LOGIN, click, database, picture, signed_in, window, write

IMAGE = "osixia/openldap:1.5.0@sha256:18742e9c449c9c1afe129d3f2f3ee15fb34cc43e5f940a20f3399728f41d7c28"
MANAGEMENT = Path(__file__).parents[2]
# The people and the group of the browser test.
PEOPLE = MANAGEMENT / "web/tests/directory.ldif"
UNIT = "ou=company,dc=example,dc=test"
NAME, PASSWORD = "directory-ada", "synthetic-directory-password"
WRITER = ["-x", "-D", "cn=admin,dc=example,dc=test", "-w", "synthetic"]
SESSIONS = f"SELECT count(*) FROM sessions s JOIN users u ON u.id = s.user_id WHERE u.username = '{NAME}' AND s.revoked_at IS NULL"
MEMBERSHIPS = f"SELECT count(*) FROM user_group_members m JOIN users u ON u.id = m.user_id WHERE u.username = '{NAME}'"


def start_directory() -> tuple[str, int, int]:
    encrypted, plain = free_port(), free_port()
    ports = ["-p", f"127.0.0.1:{encrypted}:636", "-p", f"127.0.0.1:{plain}:389"]
    folders = ["--tmpfs", "/var/lib/ldap", "-v", f"{MANAGEMENT / 'api/tests/ldap'}:/config:ro"]
    options = ["-f", "/config/slapd-tls.conf", "-h", "ldap:/// ldaps:///", "-d", "0"]
    container = docker("create", *ports, *folders, "--entrypoint", "/usr/sbin/slapd", IMAGE, *options)
    # Docker does not share the temporary folders of this machine.
    docker("cp", f"{Path(os.environ['PROTEODESK_PROVIDER_CA_FILE']).parent}/.", f"{container}:/certificate")
    docker("start", container)
    return container, encrypted, plain


def answers(container: str) -> bool:
    return subprocess.run(["docker", "exec", container, "ldapwhoami", "-x"], capture_output=True, check=False).returncode == 0


def refusal(name: str, password: str) -> int:
    """The status of a refused sign-in at the console, or 0 when it worked."""
    try:
        Console(os.environ["API_URL"], {"username": name, "password": password})
    except urllib.error.HTTPError as error:
        return error.code
    return 0


def open_window() -> None:
    sh(CONTROLLER, f"pkill -fx '(.*/)?rustdesk'; sed -i '/^access_token/d' {SETTINGS}")
    window("nohup rustdesk >/tmp/gui.log 2>&1 & sleep 12")
    click(ADDRESS_BOOK)
    click(OPEN_LOGIN)
    # The client fills in the last user name.
    window("xdotool key ctrl+a")
    write(NAME)
    window("xdotool key Tab")


def checked(expected) -> bool:
    """A service that starts looks at the directory at once. The next look comes after 15 minutes."""
    target = Path(os.environ.get("CARGO_TARGET_DIR", MANAGEMENT / "api/target"))
    environment = os.environ | {"PROTEODESK_LISTEN": f"127.0.0.1:{free_port()}"}
    service = subprocess.Popen([target / "debug/proteodesk-management", "serve"], env=environment)
    try:
        return wait(expected)
    finally:
        service.terminate()
        service.wait()


def change(container: str, *entries: str) -> None:
    docker("exec", "-i", container, "ldapmodify", *WRITER, data="\n".join(entries).encode())


def main() -> int:
    container, encrypted, plain = start_directory()
    try:
        return run(container, encrypted, plain)
    finally:
        docker("rm", "-f", container)


def run(container: str, encrypted: int, plain: int) -> int:
    check("OpenLDAP answers", wait(lambda: answers(container)), "")
    docker("exec", "-i", container, "ldapadd", *WRITER, data=PEOPLE.read_bytes())
    root = Console(os.environ["API_URL"])
    group = root.call("POST", "/user-groups", {"name": "Staff of the directory"})["id"]
    settings = {
        "name": "Company directory", "url": f"ldaps://localhost:{encrypted}", "search_account": f"cn=service,{UNIT}",
        "password": "synthetic search password", "base": UNIT, "people": "(objectClass=inetOrgPerson)", "login_attribute": "uid",
        "id_attribute": "entryUUID", "sign_up": True, "groups": [{"name": f"cn=Support,{UNIT}", "user_group_id": group}],
    }
    root.call("PUT", "/directory", settings)

    open_window()
    write("a-wrong-password")
    window("xdotool key Return; sleep 4")
    picture("wrong")
    check("a wrong password gives no session", (signed_in(), database(SESSIONS)) == (False, "0"), "")
    window("xdotool key ctrl+a")
    write(PASSWORD)
    window("xdotool key Return")
    check("the name and password of the directory open a session in the client", wait(signed_in), "")
    window("sleep 2")
    picture("signed-in")
    check("the group of the directory gives the membership", database(MEMBERSHIPS) == "1", database(MEMBERSHIPS))
    check("an empty password is refused", refusal(NAME, "") in (400, 401), refusal(NAME, ""))

    root.call("PUT", "/directory", settings | {"url": f"ldap://localhost:{plain}"})
    check("the same sign-in works with StartTLS", refusal(NAME, PASSWORD) == 0, "")

    docker("pause", container)
    check("without an answer of the directory nobody new signs in", refusal(NAME, PASSWORD) == 503, "")
    check("the local administrator still signs in", bool(Console(os.environ["API_URL"]).call("GET", "/me")), "")
    check("the client keeps its session", signed_in() and database(f"{SESSIONS} AND s.kind = 'client'") == "1", "")
    docker("unpause", container)
    check("sign-in works again when the directory is back", wait(lambda: refusal(NAME, PASSWORD) == 0), "")

    change(container, f"dn: cn=Support,{UNIT}", "changetype: modify", "replace: member", f"member: cn=Dora,{UNIT}", "")
    check("the regular check follows the group", checked(lambda: database(MEMBERSHIPS) == "0"), database(MEMBERSHIPS))
    check("and leaves the sessions alone", database(f"{SESSIONS} AND s.kind = 'client'") == "1", "")
    change(container, f"dn: cn=Ada,{UNIT}", "changetype: delete", "")
    check("the regular check ends every session of a removed person", checked(lambda: database(SESSIONS) == "0"), database(SESSIONS))
    check("the removed person cannot sign in", refusal(NAME, PASSWORD) == 401, refusal(NAME, PASSWORD))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
