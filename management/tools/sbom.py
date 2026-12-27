#!/usr/bin/env python3
"""Writes and checks the list of components (SBOM, CycloneDX) of each image. make-sbom.sh collects the inputs."""

import argparse
import json
import re
import sys
import tomllib
from pathlib import Path
from urllib.parse import quote

MANAGEMENT = Path(__file__).resolve().parent.parent
PARTS = ("hbbs", "hbbr", "management", "console", "database")
LOCKS = {"hbbs": MANAGEMENT.parent / "Cargo.lock", "hbbr": MANAGEMENT.parent / "Cargo.lock", "management": MANAGEMENT / "api/Cargo.lock"}
# Written by hand, so a list that was collected wrongly is noticed too.
NEEDED = {
    "hbbs": {"tokio", "sodiumoxide", "hbb_common", "openssl-libs-static", "musl", "rust-std"},
    "hbbr": {"tokio", "sodiumoxide", "hbb_common", "openssl-libs-static", "musl", "rust-std"},
    "management": {"axum", "sqlx", "tokio", "ca-certificates", "libc6", "rust-std"},
    "console": {"next", "react", "react-dom", "github.com/caddyserver/caddy/v2", "musl"},
    "database": {"postgresql", "musl"},
}
# Their Cargo.toml has no license, but their LICENSE file has one.
READ_LICENCES = {"ring 0.16.20": "ISC AND MIT AND OpenSSL", "webpki 0.22.0": "ISC"}
# Neither their Cargo.toml nor a file in their source names a license.
NO_LICENCE = {"default_net 0.1.0", "hbb_common 0.1.0"}
UNKNOWN = {"name": "proteodesk:license", "value": "not stated by the source"}


def component(name: str, version: str, purl: str, licence: str) -> dict:
    result = {"type": "library", "bom-ref": purl, "name": name, "version": version, "purl": purl}
    if licence:
        result["licenses"] = [{"expression": licence}]
    else:
        result["properties"] = [UNKNOWN]
    return result


def cargo(text: str) -> list[dict]:
    """Reads "cargo tree --prefix none --format '{p}|{l}'"."""
    found = []
    for line in sorted(set(text.splitlines())):
        package, licence = line.rsplit("|", 1)
        name, version, *source = package.split(" ", 2)
        version = version.removeprefix("v")
        purl = f"pkg:cargo/{name}@{quote(version)}"
        if source and source[0].startswith("(https://"):
            purl += "?vcs_url=" + quote("git+" + source[0].strip("()"), safe="")
        licence = READ_LICENCES.get(f"{name} {version}", licence.replace("MIT/X11", "MIT").replace("/", " OR "))
        if not licence and f"{name} {version}" not in NO_LICENCE:
            sys.exit(f"error: {name} {version} names no license. Read its source and add it to sbom.py")
        found.append(component(name, version, purl, licence))
    return found


def linked(text: str) -> list[dict]:
    """What the compiler adds to a program: its own library and the static libraries of the build image."""
    rust = re.search(r"^rustc (\S+)", text, re.MULTILINE)[1]
    found = [component("rust-std", rust, f"pkg:generic/rust-std@{rust}", "MIT OR Apache-2.0")]
    for name, version, licence in re.findall(r"^(\S+?)-(\d\S*) \S+ \{\S+\} \((.*)\) \[installed\]", text, re.MULTILINE):
        found.append(component(name, version, f"pkg:apk/alpine/{name}@{version}", licence))
    return found


def npm(lock: dict) -> list[dict]:
    """The packages for the finished pages. Optional ones are programs for the build."""
    found = []
    for path, package in lock["packages"].items():
        if path and not any(package.get(kind) for kind in ("dev", "optional", "devOptional", "link")):
            name = path.rpartition("node_modules/")[2]
            found.append(component(name, package["version"], f"pkg:npm/{quote(name, safe='/')}@{package['version']}", package["license"]))
    return found


def image(scan: dict) -> list[dict]:
    """Reads the list that Syft makes of an image."""
    found = []
    for item in scan["components"]:
        if item["type"] == "file":
            continue
        kept = {key: item[key] for key in ("type", "name", "version", "purl", "licenses") if key in item}
        kept["bom-ref"] = item.get("purl") or f"{item['name']}@{item.get('version', '')}"
        if not kept.get("licenses"):
            kept.pop("licenses", None)
            kept["properties"] = [UNKNOWN]
        found.append(kept)
    return found


def expected(part: str, inputs: Path) -> dict[str, dict]:
    found = image(json.loads((inputs / f"{part}.image.json").read_text()))
    if part in LOCKS:
        found += cargo((inputs / f"{part}.cargo").read_text()) + linked((inputs / f"{part}.build").read_text())
    if part == "console":
        found += npm(json.loads((MANAGEMENT / "web/package-lock.json").read_text()))
    return {item["bom-ref"]: item for item in found}


def make(part: str, inputs: Path, version: str, date: str) -> dict:
    name = f"proteodesk-{part}"
    about = {"type": "container", "bom-ref": name, "name": name, "version": version}
    components = [item for _, item in sorted(expected(part, inputs).items())]
    return {"bomFormat": "CycloneDX", "specVersion": "1.6", "version": 1, "metadata": {"timestamp": date, "component": about}, "components": components}


def problems(part: str, components: list[dict], wanted: dict[str, dict], lock: set) -> list[str]:
    listed = {item["bom-ref"]: item for item in components}
    found = [f"{key} is missing" for key in sorted(wanted.keys() - listed.keys())]
    found += [f"{key} is not in the image" for key in sorted(listed.keys() - wanted.keys())]
    found += [f"{key} differs" for key in sorted(listed.keys() & wanted.keys()) if listed[key] != wanted[key]]
    found += [f"{name} is needed" for name in sorted(NEEDED[part] - {item["name"] for item in listed.values()})]
    found += [f"{key} has no version" for key, item in listed.items() if item["type"] != "operating-system" and not item.get("version")]
    found += [f"{key} has no license" for key, item in listed.items() if not (item.get("licenses") or UNKNOWN in item.get("properties", []))]
    if part in LOCKS:
        crates = {(item["name"], item["version"]) for item in listed.values() if item.get("purl", "").startswith("pkg:cargo/")}
        found += [f"{name} {version} is not in {LOCKS[part].name}" for name, version in sorted(crates - lock)]
    return found


def refuses_changes(part: str, components: list[dict], wanted: dict[str, dict], lock: set) -> bool:
    """Whether the check notices each component that is taken out, and one that is changed."""
    changed = [{**components[0], "version": "0.0.0-changed"}, *components[1:]]
    without = (components[:i] + components[i + 1 :] for i in range(len(components)))
    return all(problems(part, items, wanted, lock) for items in (changed, *without))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("make", "check"))
    parser.add_argument("inputs", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--version")
    parser.add_argument("--date")
    options = parser.parse_args()
    failed = False
    for part in PARTS:
        path = options.out / f"proteodesk-{part}.cdx.json"
        if options.command == "make":
            path.write_text(json.dumps(make(part, options.inputs, options.version, options.date), indent=1) + "\n")
            continue
        bom = json.loads(path.read_text())
        wanted, lock = expected(part, options.inputs), set()
        if part in LOCKS:
            lock = {(item["name"], item["version"]) for item in tomllib.loads(LOCKS[part].read_text())["package"]}
        found = problems(part, bom["components"], wanted, lock)
        if not found and not refuses_changes(part, bom["components"], wanted, lock):
            found = ["the check does not notice a change"]
        unknown = [item["name"] for item in bom["components"] if UNKNOWN in item.get("properties", [])]
        print(f"{path.name}: {len(bom['components'])} components, {len(unknown)} without a stated license {unknown}")
        for problem in found:
            print(f"  error: {problem}")
        failed = failed or bool(found)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
