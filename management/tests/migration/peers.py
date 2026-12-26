"""Synthetic devices in the database of hbbs, read and written without the code of the scripts.

Usage: peers.py fill DATABASE COUNT | rows DATABASE | expected DATABASE | note DATABASE | drop DATABASE
       | view DATABASE | trigger DATABASE
"""

import base64
import hashlib
import os
import pathlib
import shutil
import sqlite3
import sys
import tempfile

FIRST_ID = 900_000_001
LONGEST_ID = 64
# What somebody else could put into the file. hbbs never does.
FOREIGN = {
    "view": "ALTER TABLE peer RENAME TO held; CREATE VIEW peer AS SELECT * FROM held;",
    "trigger": "CREATE TRIGGER added AFTER INSERT ON peer BEGIN DELETE FROM peer WHERE id = NEW.id; END;",
}
TOO_LONG = "9" * (LONGEST_ID + 1)


def fill(database: str, count: int) -> None:
    """Leaves the devices in the write-ahead log, as a server that was killed does."""
    connection = sqlite3.connect(database)
    assert connection.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
    connection.execute("PRAGMA wal_autocheckpoint=0")
    ids = [str(FIRST_ID + number) for number in range(count - 1)] + [TOO_LONG]
    for number, device in enumerate(ids):
        guid, uuid, key = (hashlib.sha256(f"{kind} {device}".encode()).digest() for kind in ("guid", "uuid", "key"))
        note = "Front desk" if number == 0 else None
        connection.execute(
            "INSERT INTO peer (guid, id, uuid, pk, created_at, status, note, info) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (guid[:16], device, uuid[:16], key, "2024-01-02 03:04:05", 1, note, '{"ip":"192.0.2.7"}'),
        )
    connection.commit()
    os._exit(0)  # Closing would empty the log.


def read(database: str) -> list[tuple]:
    """Reads a copy: opening the files themselves can change them."""
    with tempfile.TemporaryDirectory() as folder:
        for path in pathlib.Path(database).parent.glob("db_v2.sqlite3*"):
            if not path.name.endswith("-shm"):
                shutil.copy(path, folder)
        connection = sqlite3.connect(f"{folder}/db_v2.sqlite3")
        rows = connection.execute("SELECT guid, id, uuid, pk FROM peer ORDER BY id").fetchall()
        connection.close()
        return rows


def main() -> None:
    command, database = sys.argv[1:3]
    if command == "fill":
        fill(database, int(sys.argv[3]))
    elif command == "rows":
        for guid, device, uuid, key in read(database):
            print(guid.hex(), device, uuid.hex(), key.hex())
    elif command == "expected":
        for _, device, uuid, _ in read(database):
            if len(device) <= LONGEST_ID:
                print(f"{device}|{base64.b64encode(uuid).decode()}")
    elif command in ("note", "drop"):
        change = "DELETE FROM peer" if command == "drop" else "UPDATE peer SET note = 'changed'"
        with sqlite3.connect(database) as connection:
            assert connection.execute(f"{change} WHERE id = ?", (str(FIRST_ID),)).rowcount == 1
    elif command in FOREIGN:
        with sqlite3.connect(database) as connection:
            connection.executescript(FOREIGN[command])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
