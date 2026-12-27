#!/usr/bin/env bash
# Makes the release candidate for the processor of this computer: a bundle of make-bundle.sh as one file, the lists of
# the components of its images and candidate.json, which describes them. Nothing is uploaded.
# Usage: management/tools/make-candidate.sh BUNDLE EMPTY_FOLDER.
# Needs the images of build-images.sh, and what make-sbom.sh needs.
set -euo pipefail
[ $# = 2 ] || { echo "usage: $0 BUNDLE EMPTY_FOLDER" >&2; exit 2; }
bundle=$1 out=$2
tools=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
version=$(sed -n 's/^PROTEODESK_VERSION=//p' "$bundle/images.env")
"$tools/make-sbom.sh" "$out"
tar --create --file "$out/proteodesk-server-$version-$(cat "$bundle/architecture").tar" --directory "$bundle" .
"$tools/candidate.py" make "$out" --rules "$tools/candidate-rules.json" --version "$version" \
    --commit "$(git -C "$tools" rev-parse HEAD)"
