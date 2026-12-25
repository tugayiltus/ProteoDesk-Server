"""Sign in with the window of the stock client and a code of an authenticator app or from an email.

Run after lab.sh up and configure.sh: [PICTURES=folder] management.sh python3 second_factor.py app|email
The script finds the fields by their place in the 1280x800 test screen of the laboratory.
"""
import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parents[1]))
from admission import CONTROLLER, SEED, SETTINGS, sh, wait
from enroll import Console, check, failures
from seed import sent_code, totp
from window import ADDRESS_BOOK, OPEN_LOGIN, click, database, picture, signed_in, window, write

BY_EMAIL = sys.argv[1] == "email"
# The seed gives the account "mail" a verified address.
NAME = "mail" if BY_EMAIL else "bob"


def set_up_app(password: str) -> str:
    own = Console(os.environ["API_URL"], {"username": NAME, "password": password})
    key = own.call("POST", "/me/second-factor", {"password": password})["key"]
    own.call("POST", "/me/second-factor/confirm", {"code": totp(key)})
    return key


def main() -> int:
    password = SEED["users"][NAME]["password"]
    key = "" if BY_EMAIL else set_up_app(password)

    sh(CONTROLLER, f"pkill -fx '(.*/)?rustdesk'; sed -i '/^access_token/d' {SETTINGS}")
    window("nohup rustdesk >/tmp/gui.log 2>&1 & sleep 12")
    click(ADDRESS_BOOK)
    click(OPEN_LOGIN)
    # The client fills in the last user name.
    window("xdotool key ctrl+a")
    write(NAME)
    window("xdotool key Tab")
    write(password)
    picture("password")
    window("xdotool key Return; sleep 4")
    picture("code")
    check("the password alone gives no session", not signed_in(), "")
    right = sent_code(f"{NAME}@example.com") if BY_EMAIL else ""
    write("654321" if right == "123456" else "123456")
    tried = wait(lambda: database("SELECT sum(tries) FROM sign_in_steps") == "1")
    picture("wrong")
    check("a wrong code reaches the service and gives no session", tried and not signed_in(), "")
    window("xdotool key ctrl+a")
    write(right or totp(key, 1))
    check("the right code opens a session", wait(signed_in), "")
    window("sleep 2")
    picture("signed-in")
    factors = database(
        "SELECT string_agg(s.second_factor::text, ',') FROM sessions s JOIN users u ON u.id = s.user_id "
        f"WHERE u.username = '{NAME}' AND s.kind = 'client'"
    )
    check("the service knows it as a session with a second factor", factors == "true", factors)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
