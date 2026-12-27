#!/usr/bin/env python3
"""Fails when a build or a test takes something from outside that can change without a commit.

Looks at the files of ProteoDesk, not at the disabled workflows of the original projects. Run it with --self-test to
see each rule refuse an example.
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(subprocess.run(["git", "rev-parse", "--show-toplevel"], check=True, capture_output=True, text=True).stdout.strip())
FILES = (".github/workflows/proteodesk-*", "management/**", "proteodesk/**", "tools/proteodesk/**", "tests/guards/**", "libs/portable/requirements.txt")
SELF = Path(__file__).name
# A checksum has to follow a download within this number of lines.
CHECKSUM_DISTANCE = 12

DIGEST = re.compile(r"@sha256:[0-9a-f]{64}\b")
CHECKSUM = re.compile(r"sha256sum|shasum -a 256|sha256 -c|Get-FileHash")
LOCAL_IMAGE = re.compile(r"^(scratch$|proteodesk[-/]|\$\{)")
# Any name with a version is taken for an image. A number of four or more digits is a port.
IMAGE_IN_COMMAND = re.compile(
    r"(?<![\w./:@${}-])((?:[a-z0-9][\w.-]*(?::\d+)?/)*[a-z][a-z0-9_.-]*:(?:latest|stable|edge|v?\d{1,3}(?![\d])[\w.-]*))(?![\w.-]*@sha256:)(?![\w./:-])"
)
REQUEST = re.compile(r"\b(?:curl|wget|Invoke-WebRequest|iwr)(?:\.exe)?\s")
OUTSIDE = re.compile(r"https?://(?!127\.0\.0\.1|localhost|\[::1\])[\w$]")
# Only the target of the answer counts, not the one of the error messages.
NO_ANSWER = re.compile(r"(?:\s-\w*o|--output|-OutFile)[ =]?(?:/dev/null|NUL|\$null)\b|\s-\w*I\b|--head\b")
COMMANDS = [
    (re.compile(r"\bcargo (?:\+\S+ )?(?:build|check|clippy|install|run|test)\b"), "--locked", "cargo without --locked"),
    (re.compile(r"\bflutter pub get\b"), "--enforce-lockfile", "flutter pub get without --enforce-lockfile"),
    (re.compile(r"\bnpm (?:install|i)\b"), None, "npm install: use npm ci"),
]


def joined(lines):
    """The commands with their first line number, without comments. A backslash or a backtick continues a command."""
    text, start = "", 0
    for number, line in enumerate(lines, 1):
        if line.lstrip().startswith(("#", "//")):
            continue
        start = start if text else number
        text += line
        if line.rstrip().endswith(("\\", "`")):
            text = text.rstrip()[:-1]
            continue
        yield start, text
        text = ""
    if text:
        yield start, text


def check(name, text):
    lines = text.splitlines()
    stages = set()
    commands = list(joined(lines))
    for number, line in commands:
        words = line.split()
        action = re.match(r"\s*(?:- )?uses:\s*(\S+)", line)
        if action and not re.search(r"^\./|@[0-9a-f]{40}$", action[1]):
            yield number, f"action without a commit: {action[1]}"
        if "Dockerfile" in name and words[:1] == ["FROM"]:
            words = [word for word in words[1:] if not word.startswith("--")]
            if not (DIGEST.search(words[0]) or LOCAL_IMAGE.search(words[0]) or words[0] in stages):
                yield number, f"base image without a digest: {words[0]}"
            if len(words) == 3:
                stages.add(words[2])
        image = name.endswith((".yml", ".yaml")) and re.match(r"\s*(?:- )?image:\s*[\"']?([^\s\"']+)", line)
        if image and not (DIGEST.search(image[1]) or LOCAL_IMAGE.search(image[1])):
            yield number, f"image without a digest: {image[1]}"
        if REQUEST.search(line) and OUTSIDE.search(line) and not NO_ANSWER.search(line):
            after = " ".join(text for later, text in commands if number <= later <= number + CHECKSUM_DISTANCE)
            if re.search(r"\|\s*(?:sudo )?(?:ba|z|da)?sh\b|\|\s*(?:sudo )?python", line) or not CHECKSUM.search(after):
                yield number, "download without a checksum"
        if name.endswith((".sh", ".py")) and (match := IMAGE_IN_COMMAND.search(line)) and not LOCAL_IMAGE.search(match[1]):
            yield number, f"image without a digest: {match[1]}"
        for command, needed, problem in COMMANDS:
            if command.search(line) and not (needed and needed in line):
                yield number, problem
    if Path(name).name.startswith("requirements") and name.endswith(".txt"):
        for number, line in joined(lines):
            if line.strip() and not re.search(r"==\S+.*--hash=sha256:", line):
                yield number, f"package without a version and a checksum: {line.split()[0]}"


def self_test():
    digest = "@sha256:" + "a" * 64
    examples = [
        ("a.yml", "- uses: actions/checkout@v4", "- uses: actions/checkout@" + "a" * 40),
        ("Dockerfile", "FROM alpine:3 AS a", f"FROM alpine:3{digest} AS a\nFROM a"),
        ("a.yaml", "  image: postgres:17", f"  image: postgres:17{digest}"),
        ("a.sh", "curl -fsSL \\\n  -o a https://a.example/a", "curl -o a https://a.example/a\necho 1 a | sha256sum -c -"),
        ("docker.sh", "docker run --rm caddy:2-alpine true", f"docker run --rm caddy:2-alpine{digest} true"),
        ("namespace.sh", "docker run osixia/openldap:1.5.0", f"docker run osixia/openldap:1.5.0{digest}"),
        ("name.sh", 'IMAGE="ghcr.io/a/b:latest"', "docker run -p 127.0.0.1:80:8080 proteodesk-hbbs:1"),
        ("pipe.sh", "curl https://a.example/a | sh\nsha256sum a", "curl http://127.0.0.1:80/a | sh"),
        ("short.sh", "curl -fsSLo a https://a.example/a", "curl -fsSLo a https://a.example/a\necho 1 a | sha256sum -c -"),
        ("wget.sh", "wget -qO- https://a.example/a > a", "curl -s -o /dev/null https://a.example/a"),
        ("errors.sh", "curl https://a.example/a 2>/dev/null > a", "curl -fsSLo a https://a.example/a\necho 1 a | sha256sum -c -"),
        ("comment.sh", "curl -o a http://a.example/a\n# sha256sum", "curl -fsSLo a https://a.example/a\necho 1 a | sha256sum -c -"),
        ("b.sh", "cargo build --release", "cargo build --release \\\n  --locked"),
        ("c.sh", "flutter pub get", "flutter pub get --enforce-lockfile"),
        ("d.sh", "npm install", "npm ci"),
        ("requirements.txt", "requests==2.0", "requests==2.0 \\\n  --hash=sha256:00"),
    ]
    for name, bad, good in examples:
        assert len(list(check(name, bad))) == 1, f"not refused: {bad}"
        assert not list(check(name, good)), f"refused: {good}"
    print(f"{len(examples)} rules refuse their example")


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    if sys.argv[1:]:
        sys.exit(__doc__)
    listed = subprocess.run(["git", "ls-files", "-z", "--", *FILES], cwd=ROOT, check=True, capture_output=True, text=True)
    names = [name for name in listed.stdout.split("\0") if name and Path(name).name != SELF and not name.endswith(".md")]
    problems = 0
    for name in names:
        try:
            text = (ROOT / name).read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        for number, problem in check(name, text):
            print(f"{name}:{number}: {problem}")
            problems += 1
    if problems:
        sys.exit(f"{problems} inputs are not pinned")
    print(f"All inputs of {len(names)} files are pinned")


if __name__ == "__main__":
    main()
