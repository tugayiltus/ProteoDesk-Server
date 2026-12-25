"""Break copies of the simulator one rule at a time. Every copy must make the tests fail.

run.sh has to pass first: it also makes the Python environment.
"""

import pathlib
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

root = pathlib.Path(__file__).resolve().parents[2]
base = pathlib.Path(tempfile.mkdtemp())
M = {
    "provider for any device": ('if state.waiting.get(query.get("code")) != (query.get("id"), query.get("uuid")):', 'if query.get("code") not in state.waiting:'),
    "expiry": (" or time.monotonic() >= expires", ""),
    "disabled login": ('or user.get("disabled"):\n        return BAD_LOGIN', ":\n        return BAD_LOGIN".replace(":", "or False:", 1)),
    "scope": ("page(state.devices(user), query)", "page([d for u in state.users for d in state.devices(u)], query)"),
    "paging": ("rows[(current - 1) * size : current * size]", "rows[:size]"),
    "total is page size": ('"total": len(rows)', '"total": min(len(rows), size)'),
    "book access": ('if book not in {f"book-{user}"', 'if None in {f"book-{user}"'),
    "logout noop": ("del state.sessions[token]", "pass"),
    "logout body": ('del state.sessions[token]\n        return 200, ""', "del state.sessions[token]\n        return 200, {}"),
    "2fa token": ('return 200, {"type": "email_check",', 'return 200, {"access_token": "x", "type": "email_check",'),
    "uuid check": ('if known == body.get("uuid") else "UUID_MISMATCH"', ""),
    "wrapped user": ("(200, state.user_payload(user))", '(200, {"data": state.user_payload(user)})'),
    "legacy 404": ("LEGACY_BOOKS if state.legacy else MODERN_BOOKS", "LEGACY_BOOKS | MODERN_BOOKS"),
}


def run(kv):
    n, (a, b) = kv
    d = base / n.replace(" ", "_")
    (d / "tests").mkdir(parents=True)
    shutil.copytree(root / "tests/compat", d / "tests/compat")
    shutil.copytree(root / "contracts", d / "contracts")
    f = d / "tests/compat/simulator.py"
    s = f.read_text()
    assert s.count(a) == 1, (n, s.count(a))
    f.write_text(s.replace(a, b))
    r = subprocess.run(
        [root / "tests/.venv/bin/python", "-m", "pytest", "-q", "-p", "no:cacheprovider"],
        cwd=d / "tests/compat",
        capture_output=True,
        text=True,
        check=False,
    )
    return n, "killed" if r.returncode == 1 else f"SURVIVED {r.returncode}", r.stdout.strip().splitlines()[-1]


with ThreadPoolExecutor(4) as p:
    results = list(p.map(run, M.items()))
shutil.rmtree(base)
for r in results:
    print(*r, sep=" | ")
sys.exit(any(not r[1].startswith("killed") for r in results))
