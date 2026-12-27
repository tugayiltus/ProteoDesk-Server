#!/usr/bin/env bash
# Runs the commands that management/deploy/README.md shows under one heading, exactly as they are there.
# Usage: documented.sh HEADING   Run it in the root of the repository, or in a bundle where README.md says so.
set -euo pipefail
readme=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../deploy" && pwd)/README.md
commands=$(awk -v heading="## ${1:?heading}" '
    /^## / { inside = $0 == heading }
    /^```/ { code = inside && $0 == "```bash"; next }
    code' "$readme")
[ -n "$commands" ] || {
    echo "README.md has no commands under: $1" >&2
    exit 1
}
echo "$commands"
bash -euo pipefail -c "$commands"
