#!/usr/bin/env python3
"""Checks the rights of our workflows on GitHub: only signing and publishing may write or see a secret.

Usage: check-workflows.py [--self-test]

- Each workflow starts with the right to read, and no job takes more. Only the job "publish" may write.
- Only the jobs "sign" and "publish" may name a secret. Both wait for a protected environment and for the approval.
- Only a person can start a workflow with these jobs, and no workflow runs foreign code with our rights.
- No job or step goes on after a failure, so a check cannot be passed that way.
"""

import copy
import re
import sys
from pathlib import Path

import yaml

FOLDER = Path(__file__).resolve().parents[2] / ".github/workflows"
# Each protected job, and the jobs that must have ended well before it.
PROTECTED = {"sign": {"verify", "approval"}, "publish": {"sign"}}
ENVIRONMENTS = {"sign": "signing", "publish": "publication"}
READING = ({}, "read-all")
FOREIGN_CODE = {"pull_request_target", "workflow_run"}
# "secrets.NAME", "secrets['NAME']" and "toJSON(secrets)", also "secrets: inherit".
SECRET = re.compile(r"\bsecrets\b", re.IGNORECASE)


def rights(value: object) -> set[str]:
    """The rights that are more than reading."""
    if isinstance(value, dict):
        return {f"{name}: {right}" for name, right in value.items() if right not in ("read", "none")}
    return set() if value in READING else {str(value)}


def needs(job: dict) -> set[str]:
    value = job.get("needs", [])
    return {value} if isinstance(value, str) else set(value)


def expressions(value: object) -> list[str]:
    """Every name and text below this value, without comments."""
    if isinstance(value, dict):
        return [text for name, part in value.items() for text in [str(name), *expressions(part)]]
    if isinstance(value, list):
        return [text for part in value for text in expressions(part)]
    return [str(value)]


def goes_on(job: dict) -> bool:
    return any("continue-on-error" in part for part in [job, *job.get("steps", [])])


def names_secret(value: object) -> bool:
    return any(SECRET.search(text) for text in expressions(value))


def problems(workflow: dict) -> list[str]:
    found = []
    # YAML reads the word "on" as "true".
    starts = workflow.get("on", workflow.get(True))
    starts = {starts} if isinstance(starts, str) else set(starts)
    found += [f"it starts with {name}" for name in sorted(starts & FOREIGN_CODE)]
    if "permissions" not in workflow:
        found.append("it does not say its rights")
    elif more := rights(workflow["permissions"]):
        found.append(f"every job has the rights {sorted(more)}")
    if names_secret({name: part for name, part in workflow.items() if name != "jobs"}):
        found.append("every job sees a secret")
    for name, job in workflow["jobs"].items():
        more = rights(job.get("permissions", {}))
        if more and name != "publish":
            found.append(f"the job {name} has the rights {sorted(more)}")
        if goes_on(job):
            found.append(f"the job {name} goes on after a failure")
        if name not in PROTECTED:
            if names_secret(job):
                found.append(f"the job {name} sees a secret")
            if "environment" in job:
                found.append(f"the job {name} has an environment")
            continue
        environment = job.get("environment")
        if isinstance(environment, dict):
            environment = environment.get("name")
        if environment != ENVIRONMENTS[name]:
            found.append(f"the job {name} waits for the environment {environment} and not for {ENVIRONMENTS[name]}")
        if not PROTECTED[name] <= needs(job):
            found.append(f"the job {name} does not wait for {sorted(PROTECTED[name])}")
        if "if" in job:
            found.append(f"the job {name} has a condition, which can start it after a failure")
        if starts != {"workflow_dispatch"}:
            found.append(f"the job {name} can start without a person")
    return found


def self_test() -> None:
    good = {
        "on": {"workflow_dispatch": None},
        "permissions": {"contents": "read"},
        "jobs": {
            "build": {"steps": [{"run": "make"}]},
            "verify": {"needs": "build"},
            "approval": {"permissions": {"actions": "read"}},
            "sign": {"needs": ["verify", "approval"], "environment": "signing", "env": {"KEY": "${{ secrets.KEY }}"}},
            "publish": {"needs": "sign", "environment": "publication", "permissions": {"contents": "write"}},
        },
    }
    assert problems(good) == [], problems(good)
    build, sign = ["jobs", "build"], ["jobs", "sign"]
    for place, value in [
        (["permissions"], {"contents": "write"}),
        (["permissions"], "write-all"),
        (["permissions"], None),
        (["env"], {"KEY": "${{ secrets.KEY }}"}),
        (["on"], "pull_request_target"),
        (["on"], ["workflow_run"]),
        (["on"], {"workflow_dispatch": None, "pull_request": None}),
        ([*build, "permissions"], {"packages": "write"}),
        ([*build, "permissions"], {"id-token": "write"}),
        ([*build, "permissions"], "write-all"),
        ([*build, "secrets"], "inherit"),
        ([*build, "steps"], [{"env": {"KEY": "${{ secrets['KEY'] }}"}}]),
        ([*build, "steps"], [{"run": "echo '${{ toJSON(secrets) }}'"}]),
        ([*build, "environment"], "signing"),
        ([*sign, "permissions"], {"contents": "write"}),
        ([*sign, "environment"], None),
        ([*sign, "environment"], "test"),
        ([*sign, "environment"], {"name": "${{ inputs.environment }}"}),
        (["jobs", "verify", "continue-on-error"], True),
        (["jobs", "approval", "steps"], [{"run": "false", "continue-on-error": True}]),
        ([*sign, "needs"], ["verify"]),
        ([*sign, "if"], "always()"),
        (["jobs", "publish", "needs"], "verify"),
    ]:
        bad = copy.deepcopy(good)
        target = bad
        for step in place[:-1]:
            target = target[step]
        target[place[-1]] = value
        assert problems(bad), f"{place} = {value} was not seen"
    without = {name: part for name, part in good.items() if name != "permissions"}
    assert problems(without), "missing rights were not seen"
    print("the check sees every wrong right")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return 0
    files = sorted(FOLDER.glob("proteodesk-*.y*ml"))
    found = [f"{path.name}: {problem}" for path in files for problem in problems(yaml.safe_load(path.read_text(encoding="utf-8")))]
    print("\n".join(found) or f"{len(files)} workflows have only the rights that they need")
    return 1 if found or not files else 0


if __name__ == "__main__":
    sys.exit(main())
