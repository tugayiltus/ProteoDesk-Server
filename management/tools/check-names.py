#!/usr/bin/env python3
"""Fails when a file mentions the original product in a place that is not listed here with a reason (ADR-0029)."""

import re
import subprocess
import sys
from fnmatch import fnmatch
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SELF = "management/tools/check-names.py"
NAMES = re.compile(r"rustdesk|purslane|carriez|open-trade|flutter_hbb", re.IGNORECASE)

# Texts that are allowed as often as needed in the files of the pattern.
TEXTS = [
    ("management/*", r"rustdesk_id", "name of the identifier in the protocol, the database and the interface"),
    ("tests/guards/*", r"rustdesk_id", "code that a guard changes"),
    ("Cargo.*", r"https://github\.com/(rustdesk-org|open-trade)/[\w-]+", "source of a third-party library"),
    (".gitmodules", r"https://github\.com/rustdesk/hbb_common", "source of a third-party library"),
    ("src/*", r"https://github\.com/rustdesk/rustdesk-server/issues/\d+", "report that explains the code"),
]

CREDIT = "credit to the original project"
STOCK = "statement about stock clients or servers"
LAB = "test with stock clients or servers: their names, files and commands"
MIGRATION = "migration that has already run, never edited"

# Number of the other mentions in a file. A different number is an error, so that the list stays true.
PLACES = {
    ".github/workflows/build.yaml": (21, "workflow of the original project, switched off and not edited"),
    ".github/workflows/proteodesk-guides.yml": (2, STOCK),
    ".github/workflows/proteodesk-migration.yml": (1, STOCK),
    "Cargo.toml": (3, CREDIT + ", and a report that explains a dependency"),
    "README.md": (5, CREDIT),
    "SECURITY.md": (3, "where to report a problem that is also in the original"),
    "debian/changelog": (40, "history of the packages"),
    "debian/copyright": (5, "copyright and " + CREDIT),
    "docs/proteodesk/server/README.md": (7, STOCK + ", and " + CREDIT),
    "docs/proteodesk/web/README.md": (1, STOCK),
    "management/api/migrations/0002_devices.sql": (1, MIGRATION),
    "management/api/migrations/0010_device_ids.sql": (1, MIGRATION),
    "management/api/tests/releases.rs": (1, "a release of another product is refused"),
    "management/contracts/client-api.yaml": (4, STOCK),
    "management/contracts/compatibility.md": (1, STOCK),
    "management/contracts/device-api.yaml": (3, "contract between client and service"),
    "management/contracts/internal-api.yaml": (1, "contract between hbbs and service"),
    "management/tests/installation/clients.yaml": (1, LAB),
    "management/tests/installation/journey.py": (6, LAB),
    "management/tests/installation/move.py": (10, STOCK),
    "management/tests/installation/update.py": (2, LAB),
    "management/tests/lab/README.md": (1, LAB),
    "management/tests/lab/admission.py": (22, LAB),
    "management/tests/lab/build-client.sh": (4, LAB),
    "management/tests/lab/cases.sh": (9, LAB),
    "management/tests/lab/client-built.Dockerfile": (6, LAB),
    "management/tests/lab/client-entrypoint.sh": (1, LAB),
    "management/tests/lab/client.Dockerfile": (5, LAB),
    "management/tests/lab/compose.yaml": (2, LAB),
    "management/tests/lab/configure.sh": (7, LAB),
    "management/tests/lab/device_id.py": (4, LAB),
    "management/tests/lab/directory.py": (2, LAB),
    "management/tests/lab/enroll.py": (12, LAB),
    "management/tests/lab/keycloak.py": (3, LAB),
    "management/tests/lab/lab.sh": (5, LAB),
    "management/tests/lab/logs.py": (5, LAB),
    "management/tests/lab/management.sh": (1, LAB),
    "management/tests/lab/saved_password.py": (13, LAB),
    "management/tests/lab/second_factor.py": (2, LAB),
    "management/tests/lab/strategy.py": (7, LAB),
    "management/deploy/LIMITS.md": (2, "the clients and the server that people come from"),
    "management/deploy/MIGRATION.md": (14, STOCK),
    "management/deploy/README.md": (1, "the guide for the move"),
    "management/deploy/oss-inventory.sh": (3, STOCK),
    "management/deploy/oss-migrate.sh": (4, STOCK + ", and the name of its backup"),
    "management/deploy/oss-source.sh": (6, STOCK),
    "management/tests/migration/clients.sh": (6, "program of the stock clients"),
    "management/tests/migration/common.sh": (2, "image of the stock server"),
    "management/tests/migration/run.sh": (1, "name of the backup of a stock server"),
    "management/tests/recovery/run.sh": (2, "image of the stock server"),
    "management/tests/standalone/journey.py": (8, LAB),
    "management/tests/standalone/run.sh": (2, LAB),
    "management/web/app/invite/page.tsx": (1, STOCK),
    "src/common.rs": (2, CREDIT),
}


def tracked() -> list[str]:
    listing = subprocess.run(["git", "ls-files", "-s", "-z"], cwd=ROOT, check=True, capture_output=True, text=True)
    entries = [entry.split("\t", 1) for entry in listing.stdout.split("\0") if entry]
    return [path for details, path in entries if not details.startswith("160000")]  # Without submodules.


def mentions(path: str) -> list[str]:
    content = (ROOT / path).read_bytes()
    found = [f"{path}: the name of the file"] if NAMES.search(path) else []
    if b"\0" in content:
        return found
    allowed = [text for pattern, text, _ in TEXTS if fnmatch(path, pattern)]
    for number, line in enumerate(content.decode("utf-8", "replace").splitlines(), 1):
        for text in allowed:
            line = re.sub(text, "", line)
        found += [f"{path}:{number}: {line.strip()[:160]}"] * len(NAMES.findall(line))
    return found


def main() -> int:
    paths = tracked()
    problems = [f"{path} is in the list, but not in the repository" for path in PLACES if path not in paths]
    for path in paths:
        if path == SELF:
            continue
        found = mentions(path)
        expected, _ = PLACES.get(path, (0, ""))
        if len(found) != expected:
            problems += [f"{path} has {len(found)} mentions, the list allows {expected}:", *dict.fromkeys(found)]
    print("\n".join(problems) or f"{len(paths)} files, no mention without a reason")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
