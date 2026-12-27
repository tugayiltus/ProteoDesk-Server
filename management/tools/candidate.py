#!/usr/bin/env python3
"""Describes the files of a release candidate, checks them, and makes the release manifest that ProteoDesk imports.

  candidate.py make FOLDER --rules RULES --version V --commit C   writes FOLDER/candidate.json
  candidate.py check FOLDER                                       refuses a changed, missing or additional file
  candidate.py release OUT CANDIDATE.json... --channel stable|beta [--image NAME=DIGEST...]
  candidate.py --self-test [--rules RULES]

The rules name each file that a candidate can have, its system and the compatibility data. Nothing here signs or
publishes: the signature is made over the release manifest and the packages."""

import argparse
import fnmatch
import hashlib
import json
import re
import shutil
import sys
import tempfile
from pathlib import Path

FORMAT = 1
PRODUCT = "proteodesk"
NAME = "candidate.json"
VERSION = re.compile(r"\d+\.\d+\.\d+")
COMMIT = re.compile(r"[0-9a-f]{40}")
FILE_NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,199}")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")


class Refused(Exception):
    pass


def need(condition: object, message: str) -> None:
    if not condition:
        raise Refused(message)


def order(version: str) -> tuple[int, ...]:
    need(VERSION.fullmatch(version), f"{version} is not a version")
    return tuple(int(part) for part in version.split("."))


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        while block := file.read(1024 * 1024):
            digest.update(block)
    return digest.hexdigest()


def names(folder: Path) -> set[str]:
    found = set()
    for path in folder.iterdir():
        need(path.is_file() and not path.is_symlink(), f"{path.name} is not a plain file")
        found.add(path.name)
    return found - {NAME}


def rule_of(name: str, rules: dict) -> dict:
    fitting = [rule for rule in rules["files"] if fnmatch.fnmatchcase(name, rule["name"])]
    need(len(fitting) == 1, f"{name} fits {len(fitting)} rules instead of one")
    return fitting[0]


def migrations(folder: Path, recoverable: list[int]) -> list[dict]:
    numbers = sorted(int(path.name.split("_")[0]) for path in folder.glob("[0-9]*.sql"))
    need(numbers == list(range(1, len(numbers) + 1)), f"the migrations in {folder} have a gap")
    need(set(recoverable) <= set(numbers), "a recoverable migration does not exist")
    return [{"number": number, "recoverable": number in recoverable} for number in numbers]


def make(folder: Path, rules_file: Path, version: str, commit: str) -> dict:
    need(COMMIT.fullmatch(commit), f"{commit} is not a full commit")
    rules = json.loads(rules_file.read_text(encoding="utf-8"))
    files = []
    for name in sorted(names(folder)):
        need(FILE_NAME.fullmatch(name), f"{name} is not a valid file name")
        rule = {key: value for key, value in rule_of(name, rules).items() if key not in ("name", "stated_in")}
        files.append({"name": name, "size": (folder / name).stat().st_size, "sha256": sha256(folder / name), **rule})
    need(files, f"{folder} has no file")
    need({"sbom"} < {file["kind"] for file in files}, "a candidate needs a package and its list of components")
    compatibility = dict(rules["compatibility"])
    need(order(compatibility["updates_from"]) <= order(version), f"{compatibility['updates_from']} is newer than {version}")
    if place := compatibility.pop("migrations", None):
        compatibility["migrations"] = migrations(rules_file.parent / place, compatibility.pop("recoverable", []))
        compatibility["schema"] = len(compatibility["migrations"])
    result = {"format": FORMAT, "product": PRODUCT, "component": rules["component"], "version": version, "commit": commit}
    result |= {"compatibility": compatibility, "files": files}
    (folder / NAME).write_text(json.dumps(result, indent=1) + "\n", encoding="utf-8")
    return result


def read(path: Path) -> dict:
    candidate = json.loads(path.read_text(encoding="utf-8"))
    need(candidate["format"] == FORMAT and candidate["product"] == PRODUCT, f"{path} has another format")
    return candidate


def check(folder: Path) -> dict:
    candidate = read(folder / NAME)
    listed = {file["name"]: file for file in candidate["files"]}
    need(len(listed) == len(candidate["files"]), "a file is listed twice")
    present = names(folder)
    need(not listed.keys() - present, f"missing: {sorted(listed.keys() - present)}")
    need(not present - listed.keys(), f"not listed: {sorted(present - listed.keys())}")
    for name, file in listed.items():
        need((folder / name).stat().st_size == file["size"] and sha256(folder / name) == file["sha256"], f"{name} was changed")
    return candidate


def release(candidates: list[dict], channel: str, images: list[str]) -> dict:
    """Joins the candidates of one repository, for example one of each system, to one release."""
    first = candidates[0]
    for key in ("component", "version", "commit"):
        need(all(candidate[key] == first[key] for candidate in candidates), f"the candidates have more than one {key}")
    need(all(candidate["compatibility"] == first["compatibility"] for candidate in candidates), "the candidates have different compatibility data")
    compatibility = first["compatibility"]
    packages = [
        {"platform": file["platform"], "architecture": file["architecture"], "kind": file["kind"], "file": file["name"]}
        for candidate in candidates
        for file in candidate["files"]
        if file["kind"] in compatibility["installed_kinds"]
    ]
    need(len({package["file"] for package in packages}) == len(packages), "two packages have one name")
    pairs = [image.split("=", 1) for image in images]
    need(all(len(pair) == 2 and pair[0] and DIGEST.fullmatch(pair[1]) for pair in pairs), "an image needs a name and a digest")
    return {
        "format": FORMAT,
        "product": PRODUCT,
        "version": first["version"],
        "channel": channel,
        "components": {first["component"]: first["version"]},
        "commit": first["commit"],
        "updates_from": compatibility["updates_from"],
        "packages": packages,
        "images": [{"name": name, "digest": digest} for name, digest in pairs],
        "migrations": compatibility.get("migrations", []),
    }


def self_test(rules_file: Path | None) -> int:
    """Shows that each wrong candidate is refused, and that the rules agree with the source."""
    failed = []

    def refuses(what: str, action, expected: str) -> None:
        try:
            action()
        except Refused as error:
            if expected in str(error):
                return
            failed.append(f"{what}: refused for another reason: {error}")
        else:
            failed.append(f"{what}: accepted")

    commit, digest = "a" * 40, "sha256:" + "b" * 64
    sample = {
        "component": "client",
        "compatibility": {"updates_from": "1.0.0", "installed_kinds": ["msi"]},
        "files": [
            {"name": "a-*.msi", "kind": "msi", "platform": "windows", "architecture": "x86_64", "minimum_system": "Windows 10"},
            {"name": "*.cdx.json", "kind": "sbom"},
        ],
    }
    with tempfile.TemporaryDirectory() as place:
        rules, good = Path(place) / "rules.json", Path(place) / "good"
        rules.write_text(json.dumps(sample))
        good.mkdir()
        (good / "a-1.msi").write_bytes(b"package")
        (good / "a.cdx.json").write_bytes(b"{}")
        candidate = make(good, rules, "1.0.0", commit)
        if check(good) != candidate or release([candidate], "stable", [f"a={digest}"])["packages"][0]["file"] != "a-1.msi":
            failed.append("a good candidate: not described correctly")

        def changed(change, action=check) -> None:
            copy = Path(place) / "copy"
            shutil.rmtree(copy, ignore_errors=True)
            shutil.copytree(good, copy)
            change(copy)
            action(copy)

        def again(folder: Path) -> dict:
            return make(folder, rules, "1.0.0", commit)

        refuses("changed file", lambda: changed(lambda copy: (copy / "a-1.msi").write_bytes(b"packagE")), "was changed")
        refuses("longer file", lambda: changed(lambda copy: (copy / "a-1.msi").write_bytes(b"package ")), "was changed")
        refuses("missing file", lambda: changed(lambda copy: (copy / "a-1.msi").unlink()), "missing")
        refuses("additional file", lambda: changed(lambda copy: (copy / "b.txt").write_bytes(b"")), "not listed")
        refuses("folder", lambda: changed(lambda copy: (copy / "b").mkdir()), "not a plain file")
        refuses("unknown file", lambda: changed(lambda copy: (copy / "b.txt").write_bytes(b""), again), "fits 0 rules")
        refuses("no list of components", lambda: changed(lambda copy: (copy / "a.cdx.json").unlink(), again), "list of components")
        refuses("short commit", lambda: make(good, rules, "1.0.0", "abc"), "full commit")
        refuses("version", lambda: make(good, rules, "1.0", commit), "not a version")
        refuses("older release", lambda: make(good, rules, "0.9.0", commit), "newer than")
        refuses("image without a digest", lambda: release([candidate], "stable", ["a=1"]), "digest")
        refuses("two commits", lambda: release([candidate, {**candidate, "commit": "c" * 40}], "stable", []), "more than one commit")
        refuses("two packages", lambda: release([candidate, candidate], "stable", []), "one name")

    if rules_file:
        real = json.loads(rules_file.read_text(encoding="utf-8"))
        for rule in real["files"]:
            if stated := rule.get("stated_in"):
                file, text = stated
                if text not in (rules_file.parent / file).read_text(encoding="utf-8"):
                    failed.append(f"{rule['name']}: {file} does not say {text!r}")
            elif "minimum_system" in rule:
                failed.append(f"{rule['name']}: the rule does not say where its minimum system comes from")
        if place := real["compatibility"].get("migrations"):
            try:
                migrations(rules_file.parent / place, real["compatibility"].get("recoverable", []))
            except Refused as error:
                failed.append(str(error))
    for problem in failed:
        print(f"error: {problem}")
    print("The check of candidates works" if not failed else f"{len(failed)} problems")
    return 1 if failed else 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--rules", type=Path)
    commands = parser.add_subparsers(dest="command")
    for name in ("make", "check"):
        command = commands.add_parser(name)
        command.add_argument("folder", type=Path)
        if name == "make":
            command.add_argument("--rules", type=Path, required=True)
            command.add_argument("--version", required=True)
            command.add_argument("--commit", required=True)
    command = commands.add_parser("release")
    command.add_argument("out", type=Path)
    command.add_argument("candidates", type=Path, nargs="+")
    command.add_argument("--channel", choices=("stable", "beta"), required=True)
    command.add_argument("--image", action="append", default=[])
    options = parser.parse_args()
    if options.self_test:
        return self_test(options.rules)
    try:
        if options.command == "make":
            make(options.folder, options.rules, options.version, options.commit)
        if options.command in ("make", "check"):
            candidate = check(options.folder)
            print(f"{candidate['component']} {candidate['version']}: {len(candidate['files'])} files are complete and unchanged")
        elif options.command == "release":
            result = release([read(path) for path in options.candidates], options.channel, options.image)
            options.out.write_text(json.dumps(result, indent=1) + "\n", encoding="utf-8")
        else:
            parser.error("a command is needed")
    except Refused as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
