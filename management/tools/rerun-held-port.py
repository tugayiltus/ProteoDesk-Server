#!/usr/bin/env python3
"""Starts the failed jobs of a run again when a program of GitHub held port 443 of their machine.

Usage: rerun-held-port.py --self-test | RUN

On some machines of GitHub the program "outbound-proxy" listens on 127.0.0.2:443 before our first step, so a server
cannot open the port (actions/runner-images issue 15496). A new start gets another machine.

Nothing is started again when a job failed for any other reason, or when its branch has a newer commit. The workflow
proteodesk-rerun.yml limits the number of attempts. It needs `gh` with the right "actions: write" and GITHUB_REPOSITORY.
"""

import json
import os
import re
import subprocess
import sys

ERROR = "##[error]"
# The reason stands directly above the error. Lines further up may belong to a test that wants this message.
LINES_ABOVE = 5
HELD = re.compile(r'port 443/tcp\..*"outbound-proxy"|failed to bind host port (?:for )?\S*:443[:/].*address already in use')


def held(log: str) -> bool:
    """Whether the first failed step of this log ended because the port was held."""
    lines = log.splitlines()
    end = next((number for number, line in enumerate(lines) if ERROR in line), None)
    return end is not None and any(HELD.search(line) for line in lines[max(0, end - LINES_ABOVE) : end])


def gh(*words: str) -> str:
    # A log can hold bytes that are not UTF-8.
    return subprocess.run(["gh", *words], check=True, stdout=subprocess.PIPE).stdout.decode(errors="replace")


def log_of(repository: str, job: int) -> str:
    return gh("run", "view", "--repo", repository, "--job", str(job), "--log")


def again(repository: str, run: str) -> str:
    about = json.loads(gh("api", f"repos/{repository}/actions/runs/{run}"))
    branch = json.loads(gh("api", f"repos/{repository}/branches/{about['head_branch']}"))
    if branch["commit"]["sha"] != about["head_sha"]:
        return "not started again: the branch has a newer commit"
    jobs = json.loads(gh("api", f"repos/{repository}/actions/runs/{run}/jobs?per_page=100"))["jobs"]
    failed = [job for job in jobs if job["conclusion"] not in ("success", "skipped")]
    others = [job["name"] for job in failed if not held(log_of(repository, job["id"]))]
    if others or not failed:
        return f"not started again: another reason in {others}"
    gh("run", "rerun", run, "--failed", "--repo", repository)
    return f"started again, port 443 was held: {[job['name'] for job in failed]}"


def self_test() -> None:
    preflight = (
        "problem: ports: another program uses port 443/tcp. Stop it: LISTEN 0 4096 127.0.0.2:443 0.0.0.0:* "
        'users:(("outbound-proxy",pid=1955,fd=4))\nerror: problems found: 1. Nothing was changed\n'
    )
    docker = "Error response from daemon: failed to bind host port for 0.0.0.0:443:172.31.253.2:8443/tcp: address already in use\n"
    docker_short = "Error: failed to bind host port 0.0.0.0:443/tcp: address already in use\n"
    end = "##[error]Process completed with exit code 1.\n"
    for log in [preflight + end, docker + end, docker_short + end, "one\n" * 9 + docker + end + "later\n"]:
        assert held(log), log
    for log in [
        "",
        docker,
        "assertion failed\n" + end,
        preflight.replace("outbound-proxy", "nginx") + end,
        docker.replace(":443:", ":21117:") + end,
        docker + "a later step\n" * LINES_ABOVE + end,
        "assertion failed\n" + end + docker + end,
    ]:
        assert not held(log), log
    print("only a held port 443 is seen")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    if len(sys.argv) != 2 or not sys.argv[1].isdigit():
        print(__doc__, file=sys.stderr)
        return 2
    print(again(os.environ["GITHUB_REPOSITORY"], sys.argv[1]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
