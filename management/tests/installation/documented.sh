#!/usr/bin/env bash
# Runs the commands that a guide in management/deploy shows under one heading, exactly as they are there.
# Usage: documented.sh HEADING [GUIDE]   The guide is README.md if there is none. Run it in the root of the
# repository, or in a bundle where README.md says so.
set -euo pipefail
guide=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../deploy" && pwd)/${2:-README.md}
commands=$(awk -v heading="## ${1:?heading}" '
    /^## / { inside = $0 == heading }
    /^```/ { code = inside && $0 == "```bash"; next }
    code' "$guide")
[ -n "$commands" ] || {
    echo "${2:-README.md} has no commands under: $1" >&2
    exit 1
}
echo "$commands"
bash -euo pipefail -c "$commands"
