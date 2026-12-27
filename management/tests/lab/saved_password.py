"""Connect with a device password from an address book, in the window of the stock client.

Run after lab.sh up, configure.sh and build-hbbs.sh: [PICTURES=folder] management.sh python3 saved_password.py
A session counts only when text typed in the window of the controller creates a file on the target.
A refusal counts only when the connection reached the target and the client then opens the session with the password
that is typed in its window: without a connection there is no window that takes a password.
The stock hbbs does not answer the key exchange of a client that is signed in, so the check needs the hbbs of this
repository with admission, and a target that the account may connect to.
"""
import base64
import hashlib
import json
import os
import sys
import time
import urllib.request

from admission import CONTROLLER, PASSWORD, SEED, TARGET, close, hbbs, logins, sh, sign_in, types, wait
from enroll import Console, check, failures, run_client
from window import ADDRESS_BOOK, click, picture, window, write

BOOKS, FIRST_BOOK, SECOND_BOOK, TILE = (555, 420), (530, 520), (530, 560), (776, 450)
SESSION_SECONDS = 8
SESSION_WINDOW = "DISPLAY=:1 xdotool search --onlyvisible --name 'Remote Desktop'"


class Client:
    """The client API with an account of its own, for what the other people of a book do."""

    def __init__(self, name: str) -> None:
        self.headers = {"Content-Type": "application/json"}
        login = {"username": name, "password": SEED["users"][name]["password"], "id": "lab-other", "uuid": "bGFi"}
        self.headers["Authorization"] = f"Bearer {self.call('POST', '/login', login)['access_token']}"

    def call(self, method: str, path: str, body: object = None) -> dict:
        data = json.dumps(body or {}).encode()
        request = urllib.request.Request(f"{os.environ['API_URL']}/api{path}", data, self.headers, method=method)
        with urllib.request.urlopen(request) as reply:
            return json.loads(reply.read() or b"{}")


def arrivals() -> int:
    """Connections that reached the target, with or without a login."""
    return int(sh(TARGET, "cat /root/.local/share/logs/*Desk/server/*.log | grep -c 'Connection opened from'") or 0)


def open_device(step: str, book: tuple[int, int]) -> None:
    """Open the client without anything that it remembers, and open the device from the address book."""
    close(CONTROLLER)
    sh(CONTROLLER, "pkill -fx '(.*/)?rustdesk'; rm -rf /root/.config/rustdesk/peers /root/.config/rustdesk/RustDesk_ab; sleep 1")
    sh(TARGET, "rm -f /tmp/typed")
    window("nohup rustdesk >/tmp/gui.log 2>&1 & sleep 12")
    click(ADDRESS_BOOK)
    window("sleep 3")
    picture(f"{step}-list")
    click(BOOKS)
    picture(f"{step}-books")
    click(book)
    window("sleep 2")
    picture(f"{step}-book")
    window(f"xdotool mousemove {TILE[0]} {TILE[1]} click --repeat 2 --delay 120 1")
    pressed = time.monotonic()
    shown = wait(lambda: bool(sh(CONTROLLER, SESSION_WINDOW)), SESSION_SECONDS)
    windows = sh(CONTROLLER, f"for w in $({SESSION_WINDOW}); do DISPLAY=:1 xdotool getwindowname $w; done").splitlines()
    print(f"note {step}: session window", f"after {time.monotonic() - pressed:.1f} s" if shown else "missing", windows, flush=True)
    time.sleep(max(0, pressed + SESSION_SECONDS - time.monotonic()))
    picture(f"{step}-session")


def connect(step: str, book: tuple[int, int]) -> bool:
    before = logins()
    open_device(step, book)
    typed = types(CONTROLLER)
    picture(f"{step}-typed")
    return typed and logins() > before


def refused(step: str, book: tuple[int, int], retry: bool) -> bool:
    """No login although the connection arrived, and a login as soon as the right password is typed in the window.

    With retry the client first says that the password is wrong, and Return asks for another one.
    """
    arrived, before = arrivals(), logins()
    open_device(step, book)
    if arrivals() == arrived or logins() != before:
        print(f"note {step}: connections {arrivals() - arrived}, logins {logins() - before}", flush=True)
        return False
    window(f"xdotool windowactivate $({SESSION_WINDOW} | head -1); sleep 1" + ("; xdotool key Return; sleep 2" if retry else ""))
    picture(f"{step}-prompt")
    write(PASSWORD)
    picture(f"{step}-password")
    window("xdotool key Return; sleep 3")
    typed = types(CONTROLLER)
    picture(f"{step}-typed")
    print(f"note {step}: after the right password: logins {logins() - before}, typed {typed}", flush=True)
    return typed and logins() > before


def reason() -> str:
    """What the client says about its last connection."""
    lines = sh(CONTROLLER, "cat /root/.local/share/logs/RustDesk/rustdesk_rCURRENT.log").splitlines()
    return next((line.split("] ")[-1] for line in reversed(lines) if "Connection closed" in line or "secure_connection" in line), "no connection")


def main() -> int:
    target = run_client(TARGET, "--get-id")[1].splitlines()[-1]
    alice, console = Client("alice"), Console(os.environ["API_URL"])
    token = console.call("POST", "/tokens", {"name": "Lab saved passwords", "scopes": ["enroll", "assign"], "days": 1})["token"]
    for arguments in (["--deploy", "--token", token], ["--assign", "--token", token, "--user_name", "alice"]):
        code, text = run_client(TARGET, *arguments)
        check(f"the target runs {arguments[0]}", code == 0, text.splitlines()[-1:])
    hbbs()
    sign_in(CONTROLLER, "alice")
    shared = alice.call("POST", "/ab/shared/profiles?current=1&pageSize=100")["data"][0]["guid"]
    personal = alice.call("POST", "/ab/personal")["guid"]
    for book in (shared, personal):
        # The target is then the only device, so its tile is the first one.
        peers = alice.call("POST", f"/ab/peers?ab={book}&current=1&pageSize=100")["data"]
        alice.call("DELETE", f"/ab/peer/{book}", [peer["id"] for peer in peers])

    alice.call("POST", f"/ab/peer/add/{shared}", {"id": target, "alias": "Target", "password": PASSWORD})
    check("the password of the device goes before the one of the book", connect("device", SECOND_BOOK), reason())

    alice.call("PUT", f"/ab/peer/update/{shared}", {"id": target, "password": ""})
    check("the target refuses a wrong password of the book", refused("wrong", SECOND_BOOK, retry=True), reason())
    console.call("PUT", f"/address-books/{shared}/password", {"password": PASSWORD})
    check("the password of the book opens a device without its own", connect("book", SECOND_BOOK), reason())

    salt = sh(TARGET, "sed -n \"s/^salt = '\\(.*\\)'/\\1/p\" /root/.config/rustdesk/RustDesk.toml")
    known = base64.b64encode(hashlib.sha256((PASSWORD + salt).encode()).digest()).decode()
    alice.call("POST", f"/ab/peer/add/{personal}", {"id": target, "alias": "Target"})
    check("without a saved password the target asks for one", refused("none", FIRST_BOOK, retry=False), reason())
    alice.call("PUT", f"/ab/peer/update/{personal}", {"id": target, "hash": known})
    check("the personal book opens the device", connect("personal", FIRST_BOOK), reason())
    close(CONTROLLER)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
