#!/usr/bin/env python3
"""Compares two builds of the images of the server, made from the same source on different computers.

Usage: compare-images.py list OUT.json            lists the images of build-images.sh, with every file in them
       compare-images.py compare ONE.json TWO.json  each difference must be written down in build-differences.json
       compare-images.py --self-test

The times of the files are not compared: a build always has its own. The console has a random build number in names and
texts. It is replaced by one word before the comparison, so every other change still shows.
"""

import argparse
import fnmatch
import hashlib
import json
import re
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parent.parent
IMAGES = HERE.parent / "deploy/target/images.env"
DIFFERENCES = HERE / "build-differences.json"
PROGRAMS = ("hbbs", "hbbr")
BUILD_NUMBER = re.compile(r"srv/_next/static/([\w-]+)/_buildManifest\.js")
KINDS = {tarfile.REGTYPE: "file", tarfile.DIRTYPE: "folder", tarfile.SYMTYPE: "link", tarfile.LNKTYPE: "second name"}


def output(*command: str) -> str:
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def files_of(archive: Path) -> dict[str, list]:
    with tarfile.open(archive) as tar:
        found = (BUILD_NUMBER.fullmatch(member.name) for member in tar)
        number = next((match[1].encode() for match in found if match), None)

        def plain(data: bytes) -> bytes:
            return data.replace(number, b"BUILD-NUMBER") if number else data

        files = {}
        for member in tar:
            content = member.linkname
            if member.isreg():
                content = hashlib.sha256(plain(tar.extractfile(member).read())).hexdigest()
            name = plain(member.name.encode()).decode()
            files[name] = [KINDS.get(member.type, "other"), oct(member.mode), member.uid, member.gid, content]
        return files


def describe(image: str) -> dict:
    details = json.loads(output("docker", "image", "inspect", image))[0]
    container = output("docker", "create", image)
    try:
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder) / "image.tar"
            subprocess.run(["docker", "export", "--output", archive, container], check=True)
            files = files_of(archive)
    finally:
        output("docker", "rm", container)
    return {
        "image": image,
        "settings": {"system": details["Os"], "architecture": details["Architecture"], "config": details["Config"]},
        "files": files,
    }


def list_images(out: Path) -> None:
    images = dict(re.findall(r"^PROTEODESK_(\w+)_IMAGE=(.+)$", IMAGES.read_text(encoding="utf-8"), re.MULTILINE))
    result = {part.lower(): describe(image) for part, image in images.items()}
    expected = re.search(r'^version = "(.+)"$', (SOURCE / "Cargo.toml").read_text(encoding="utf-8"), re.MULTILINE)[1]
    for program in PROGRAMS:
        version = output("docker", "run", "--rm", "--network", "none", result[program]["image"], "--version")
        if version.split()[-1:] != [expected]:
            sys.exit(f"{program} says it is {version!r}, the source is {expected}")
        result[program]["version"] = version
    out.write_text(json.dumps(result), encoding="utf-8")
    for part, image in result.items():
        print(f"{part}: {image['image']}, {len(image['files'])} files")


def compare(one: dict, two: dict, known: list[dict]) -> tuple[list[str], list[str]]:
    """The differences that are written down, and the others."""
    expected, other = [], []
    if one.keys() != two.keys() or not one:
        return [], [f"the builds have different images: {sorted(one)} and {sorted(two)}"]
    for part in sorted(one):
        first, second = one[part], two[part]
        other += [f"{part}: {key} differs" for key in ("image", "settings", "version") if first.get(key) != second.get(key)]
        for name in sorted(first["files"].keys() | second["files"].keys()):
            before, after = first["files"].get(name), second["files"].get(name)
            if before == after:
                continue
            line = f"{part}: /{name}: {before} and {after}"
            reasons = [entry["reason"] for entry in known if entry["image"] == part and fnmatch.fnmatchcase(name, entry["file"])]
            # Only the content of a known file may differ.
            if reasons and before and after and before[:-1] == after[:-1]:
                expected.append(f"{part}: /{name}: {reasons[0]}")
            else:
                other.append(line)
    return expected, other


def self_test() -> None:
    def build(**files: str) -> dict:
        return {"hbbs": {"image": "one", "settings": {}, "files": {name: ["file", "0o644", 0, 0, text] for name, text in files.items()}}}

    known = [{"image": "hbbs", "file": "log*", "reason": "has a time"}]
    base = build(program="a", log="1")
    assert compare(base, base, known) == ([], [])
    assert compare(base, build(program="a", log="2"), known) == (["hbbs: /log: has a time"], [])
    foreign_owner = build(program="a", log="1")
    foreign_owner["hbbs"]["files"]["log"][2] = 5
    renamed = build(program="a", log="1")
    renamed["hbbs"]["image"] = "two"
    for case in (build(program="b", log="1"), build(log="1"), build(program="a"), foreign_owner, renamed, {}):
        assert compare(base, case, known)[1], case
    assert compare(base, build(program="a", log="2"), [])[1]
    for entry in json.loads(DIFFERENCES.read_text(encoding="utf-8")):
        assert entry.keys() == {"image", "file", "reason"} and entry["reason"], entry
    print("the comparison sees every kind of difference")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--self-test", action="store_true")
    commands = parser.add_subparsers(dest="command")
    commands.add_parser("list").add_argument("out", type=Path)
    both = commands.add_parser("compare")
    both.add_argument("one", type=Path)
    both.add_argument("two", type=Path)
    options = parser.parse_args()
    if options.self_test:
        self_test()
    elif options.command == "list":
        list_images(options.out)
    elif options.command == "compare":
        one, two, known = (json.loads(path.read_text(encoding="utf-8")) for path in (options.one, options.two, DIFFERENCES))
        expected, other = compare(one, two, known)
        for title, lines in (("written down", expected), ("NOT written down", other)):
            print(f"{len(lines)} differences are {title}")
            print("".join(f"  {line}\n" for line in lines), end="")
        sys.exit(1 if other else 0)
    else:
        parser.error("name a command")


if __name__ == "__main__":
    main()
