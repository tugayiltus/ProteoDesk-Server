"""Remove one guard at a time from a copy of the source and check that its tests fail.

Usage: run.py service|hbbs [--shard 1 --shards 9] [--limit 3] [--check] [part of a name ...]

The guards of the service need Docker, because its tests use a disposable PostgreSQL and OpenLDAP.
"""

import argparse
import contextlib
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import hbbs
import service

ROOT = pathlib.Path(__file__).resolve().parents[2]
API = ROOT / "management/api"
SOURCES = {"service": API, "hbbs": ROOT}
MUTANTS = {"service": service.MUTANTS, "hbbs": hbbs.MUTANTS}
# A removed guard can make a test wait for ever.
TEST_SECONDS = 600
CAUGHT, STALE, NO_BUILD, SURVIVED, NO_RESULT = "caught", "STALE", "NO BUILD", "SURVIVED", "NO RESULT"
MEANING = {
    STALE: "its text is not in the source",
    NO_BUILD: "the source without it does not compile",
    SURVIVED: "no test fails without it",
    NO_RESULT: "the tests crashed or took too long, and no test failed",
}


def without(suite: str, name: str, source: str) -> str | None:
    """The source without this guard, or None when a text of the guard is not in it."""
    _, *texts = MUTANTS[suite][name]
    for old, new in zip(texts[::2], texts[1::2], strict=True):
        if old not in source:
            return None
        source = source.replace(old, new)
    return source


def test_command(suite: str, names: list[str]) -> list[str]:
    """The tests that must catch these guards."""
    if suite == "hbbs":
        return ["cargo", "test", "--locked", "-p", "hbbs", "--lib", "--test", "admission", "--test", "outbound", "--test", "relay_regions"]
    files = sorted({service.test_file(name) for name in names})
    return ["cargo", "test", "--locked", *(part for file in files for part in ("--test", file))]


def start_container(arguments: list[str], port: str, ready: list[str]) -> tuple[str, str]:
    """Start a container and return its name and the local address of its port."""
    container = subprocess.check_output(["docker", "run", "-d", "--rm", "-p", f"127.0.0.1::{port}", *arguments], text=True).strip()
    for _ in range(120):
        if subprocess.run(["docker", "exec", container, *ready], check=False, capture_output=True).returncode == 0:
            break
        time.sleep(0.5)
    else:
        subprocess.run(["docker", "rm", "-f", container], check=True, capture_output=True)
        raise RuntimeError(f"not ready: {arguments}")
    return container, subprocess.check_output(["docker", "port", container, f"{port}/tcp"], text=True).split()[0]


@contextlib.contextmanager
def servers(suite: str):
    """The servers that the tests need, as environment variables."""
    if suite == "hbbs":
        yield {}
        return
    containers = []
    try:
        postgres = ["--tmpfs", "/var/lib/postgresql/data", "-e", "POSTGRES_PASSWORD=synthetic", "postgres:17-alpine@sha256:84962f84a57fd2e6333de040999ad81cb6497e10bbf428579955fec06c5db325", "-c", "fsync=off", "-c", "max_connections=500"]
        container, database = start_container(postgres, "5432", ["pg_isready", "-qh", "127.0.0.1"])
        containers.append(container)
        slapd = ["--tmpfs", "/var/lib/ldap", "-v", f"{API}/tests/ldap:/config:ro", "--entrypoint", "/usr/sbin/slapd", "osixia/openldap:1.5.0@sha256:18742e9c449c9c1afe129d3f2f3ee15fb34cc43e5f940a20f3399728f41d7c28", "-f", "/config/slapd.conf", "-h", "ldap:///", "-d", "0"]
        container, directory = start_container(slapd, "389", ["ldapwhoami", "-x"])
        containers.append(container)
        yield {"DATABASE_URL": f"postgres://postgres:synthetic@{database}/postgres", "LDAP_URL": f"ldap://{directory}"}
    finally:
        if containers:
            subprocess.run(["docker", "rm", "-f", *containers], check=True, capture_output=True)


def run_tests(command: list[str], copy: pathlib.Path, environment: dict[str, str]) -> tuple[int | None, str]:
    """The exit code, or None after the time limit, and the output."""
    # In a group of its own, so that the time limit also ends what the tests started.
    with subprocess.Popen(command, cwd=copy, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace", start_new_session=True) as process:
        try:
            output = process.communicate(timeout=TEST_SECONDS)[0]
            return process.returncode, output
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            return None, process.communicate()[0]


def run(suite: str, name: str, copy: pathlib.Path, environment: dict[str, str]) -> str:
    """Remove one guard in the copy and tell what the tests made of it."""
    path = copy / "src" / MUTANTS[suite][name][0]
    source = path.read_text()
    mutated = without(suite, name, source)
    if mutated is None:
        print(f"{STALE:9} {name}", flush=True)
        return STALE
    started = time.monotonic()
    command = test_command(suite, [name])
    path.write_text(mutated)
    try:
        build = subprocess.run([*command, "--no-run"], cwd=copy, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False)
        code, output = (None, build.stdout) if build.returncode else run_tests(command, copy, environment)
    finally:
        path.write_text(source)
    # The names of the tests show whether the guard was missed or something else failed, such as a time limit.
    failed = re.findall(r"^test (\S+) \.\.\. FAILED$", output, re.MULTILINE)
    result = NO_BUILD if build.returncode else CAUGHT if failed else SURVIVED if code == 0 else NO_RESULT
    print(f"{result:9} {name} | {time.monotonic() - started:.0f} s | {', '.join(failed)}", flush=True)
    if result in (NO_BUILD, NO_RESULT):
        print(output[-4000:], flush=True)
    return result


def summary(title: str, results: dict[str, str], total: int) -> str:
    """The result as Markdown, with every guard that is not caught."""
    lines = [f"### {title}", "", f"{total} guards, {len(results)} run, {list(results.values()).count(CAUGHT)} caught", ""]
    lines += [f"- **{result}** `{name}`: {MEANING[result]}" for name, result in results.items() if result != CAUGHT]
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("suite", choices=SOURCES)
    parser.add_argument("names", nargs="*", metavar="part of a name")
    parser.add_argument("--shard", type=int, default=1, help="the part to run, from 1")
    parser.add_argument("--shards", type=int, default=1, help="the number of parts")
    parser.add_argument("--limit", type=int, default=0, help="only so many guards of the part, 0 for all")
    parser.add_argument("--check", action="store_true", help="only look for the text of the guards")
    options = parser.parse_args()
    if not 1 <= options.shard <= options.shards:
        parser.error("--shard must be between 1 and --shards")
    suite, source = options.suite, SOURCES[options.suite]
    names = [name for name in MUTANTS[suite] if not options.names or any(part in name for part in options.names)]
    names = names[options.shard - 1 :: options.shards]
    if options.limit:
        # Spread over the list, because neighbours have the same tests.
        names = names[:: max(1, len(names) // options.limit)][: options.limit]
    if not names:
        parser.error("no such guard")
    if options.check:
        stale = [name for name in names if without(suite, name, (source / "src" / MUTANTS[suite][name][0]).read_text()) is None]
        print(f"{len(names)} guards, {len(stale)} not in the source", *stale, sep="\n")
        return 1 if stale else 0

    results: dict[str, str] = {}
    try:
        with tempfile.TemporaryDirectory() as folder, servers(suite) as addresses:
            copy = pathlib.Path(folder) / "source"
            shutil.copytree(source, copy, ignore=shutil.ignore_patterns("management", ".git", "target"))
            environment = os.environ | {"CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_INCREMENTAL": "0", "CARGO_TARGET_DIR": str(source / "target")} | addresses
            # The unchanged source must pass, otherwise every guard would look caught.
            subprocess.run(test_command(suite, names), cwd=copy, env=environment, check=True)
            for name in names:
                results[name] = run(suite, name, copy, environment)
    finally:
        text = summary(f"{suite} {options.shard}/{options.shards}", results, len(names))
        print(text, flush=True)
        if path := os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(path, "a", encoding="utf-8") as file:
                file.write(text)
    return 0 if all(result == CAUGHT for result in results.values()) else 1


if __name__ == "__main__":
    sys.exit(main())
