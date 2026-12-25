"""The window of the stock client on the 1280x800 test screen of the laboratory."""
import os
import subprocess
from pathlib import Path

from admission import CONTROLLER, SETTINGS, sh

# The folder for pictures, when the caller wants some.
PICTURES = os.environ.get("PICTURES")
ADDRESS_BOOK, OPEN_LOGIN = (594, 367), (734, 515)


def window(command: str) -> None:
    sh(CONTROLLER, f"export DISPLAY=:1; {command}")


def click(place: tuple[int, int]) -> None:
    window(f"xdotool mousemove {place[0]} {place[1]} click 1; sleep 2")


def write(text: str) -> None:
    # One key at a time: on a busy machine the client loses equal letters that follow each other closely.
    window(f"for letter in {' '.join(text)}; do xdotool type \"$letter\"; sleep 0.2; done; sleep 1")


def picture(name: str) -> None:
    if PICTURES:
        window("import -window root /tmp/picture.png")
        image = subprocess.run([*CONTROLLER, "cat", "/tmp/picture.png"], capture_output=True, check=True).stdout
        Path(PICTURES, f"{name}.png").write_bytes(image)


def database(query: str) -> str:
    command = ["docker", "exec", os.environ["POSTGRES_CONTAINER"], "psql", "-U", "postgres", "-tAc", query]
    return subprocess.run(command, capture_output=True, text=True, check=True).stdout.strip()


def signed_in() -> bool:
    return bool(sh(CONTROLLER, f"grep '^access_token' {SETTINGS} | grep -v \"''\""))
