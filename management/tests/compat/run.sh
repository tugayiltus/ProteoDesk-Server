#!/usr/bin/env bash
# Lint and run the client API contract tests in a project-local environment.
set -euo pipefail
cd "$(dirname "$0")"
VENV=../.venv
[ -x "$VENV/bin/python" ] || uv venv -q --python 3.12 "$VENV"
uv pip install -q --python "$VENV/bin/python" -r requirements.txt
export PYTHONDONTWRITEBYTECODE=1 RUFF_NO_CACHE=true
"$VENV/bin/ruff" check --line-length 160 .
"$VENV/bin/python" -m pytest -q -p no:cacheprovider "$@"
