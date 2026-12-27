#!/usr/bin/env bash
# Breaks a bundle in each way that it must notice, and expects that it refuses and that the server stays as it was.
# Then it takes the protection away and expects that the same bundle passes, so the protection is what refuses it.
# Usage: sudo bundle.sh BUNDLE INSTALLATION CERTIFICATES
# BUNDLE is newer than the server in INSTALLATION, which runs. CERTIFICATES is the folder with server.crt and server.key.
set -euo pipefail
export LC_ALL=C
bundle=$(realpath "${1:?bundle}")
installation=$(realpath "${2:?installation}")
certificates=$(realpath "${3:?certificates}")
# Next to the bundle, because the copies are hard links.
work=$(mktemp -d "$bundle.test.XXXXXX")
copy=$work/copy
trap 'rm -rf "${work:?}"' EXIT

count=0
passed() {
    count=$((count + 1))
    echo "ok   $1"
}
wrong() {
    echo "FAIL $1" >&2
    exit 1
}
server() {
    find "$installation" ! -path '*/data/*' -printf '%p %m %U:%G %s %T@\n' | sort
    find "$installation" ! -path '*/data/*' -type f -exec sha256sum {} + | sort
    docker ps --no-trunc --format '{{.ID}} {{.Image}}' | sort
    docker volume ls --quiet
}
images() { docker image ls --no-trunc --format '{{.Repository}}:{{.Tag}} {{.ID}}' | sort; }
fresh() {
    rm -rf "${copy:?}"
    cp -al "$bundle" "$copy"
}
# A changed file gets a new inode, so that the bundle itself stays as it is.
change() { sed -i "$2" "$copy/$1"; } # file, sed script
new_sums() { (cd "$copy" && rm SHA256SUMS && find . -type f -print0 | xargs -0 sha256sum >"$work/sums" && mv "$work/sums" SHA256SUMS); }
without() { # file, sed script that takes the protection away
    cp "$copy/$1" "$work/before"
    change "$1" "$2"
    ! cmp -s "$work/before" "$copy/$1" || wrong "the protection is not in $1"
}
without_sums() {
    without recovery.sh '/^if .*check_bundle/d'
}
update() { "$copy/offline.sh" update --backup-to "$work/backup" --sealing-key-to "$work/key" --installation "$installation"; }
install_again() {
    "$copy/offline.sh" install --address desk.example.com --installation "$installation" \
        --certificate "$certificates/server.crt" --certificate-key "$certificates/server.key"
}
run() { # command...
    code=0
    output=$("$@" 2>&1) || code=$?
    printf '     %s\n' "${output//$'\n'/$'\n'     }"
}
refused() { # name, text, command...
    local name=$1 text=$2
    shift 2
    run "$@"
    [ "$code" != 0 ] || wrong "$name: it was not refused"
    grep -qF -- "$text" <<<"$output" || wrong "$name: the message is missing: $text"
    [ "$(server)" = "$server_before" ] || wrong "$name: the server is not as before"
    [ ! -e "$work/backup" ] || wrong "$name: there is a backup"
    passed "$name is refused"
}
nothing_loaded() { [ "$(images)" = "$images_before" ] || wrong "$1: images were loaded"; }
accepted() { # name, command...
    local name=$1
    shift
    run "$@"
    [ "$code" = 0 ] || wrong "$name: still refused"
    passed "$name passes without the protection"
}
server_before=$(server) images_before=$(images)
# The same three commands for each thing that the checksums find.
found_by_sums() { # name, text
    refused "$1" "$2" update
    refused "$1, at the installation" "$2" install_again
    refused "$1, at another program of the bundle" "$2" "$copy/preflight.sh" --installation "$installation"
    nothing_loaded "$1"
    without_sums
    accepted "$1" "$copy/offline.sh" check
}

fresh
run "$copy/offline.sh" check
[ "$code" = 0 ] || wrong 'the bundle itself does not pass'
grep -qF 'do not prove who made it' <<<"$output" || wrong 'it does not say what the checksums cannot prove'
passed 'the bundle itself passes'

fresh
change setup.sh "\$a # changed"
found_by_sums 'a changed program' 'missing, damaged or changed'

fresh
cp --remove-destination "$bundle/images/hbbs.tar" "$copy/images/hbbs.tar"
printf x >>"$copy/images/hbbs.tar"
found_by_sums 'a changed image' 'missing, damaged or changed'

fresh
rm "$copy/backup.sh"
found_by_sums 'a missing file' 'missing, damaged or changed'

fresh
touch "$copy/images/another.tar"
found_by_sums 'an additional file' 'do not belong to it: ./images/another.tar'

fresh
ln -s /etc/passwd "$copy/link"
found_by_sums 'an additional link' 'do not belong to it: ./link'

fresh
rm "$copy/SHA256SUMS"
refused 'a bundle without checksums' 'SHA256SUMS is missing' update
nothing_loaded 'a bundle without checksums'

fresh
case $(cat "$copy/architecture") in amd64) other=arm64 ;; *) other=amd64 ;; esac
change architecture "s/.*/$other/"
new_sums
refused 'a bundle for another processor' "the bundle is for $other" update
nothing_loaded 'a bundle for another processor'
without offline.sh '/the bundle is for/d'
new_sums
accepted 'a bundle for another processor' "$copy/offline.sh" check

fresh
refused 'a backup in the folder of the bundle' 'is in the folder of the bundle' \
    "$copy/offline.sh" update --backup-to "$copy/backup" --sealing-key-to "$work/key" --installation "$installation"

fresh
change images.env 's/^PROTEODESK_VERSION=.*/PROTEODESK_VERSION=0.0.1/'
new_sums
refused 'an older version' 'the older version 0.0.1' update
nothing_loaded 'an older version'

# The checksums are right here, but the name in images.env leads to another image than the one in the archive.
fresh
name=$(sed -n 's/^PROTEODESK_HBBS_IMAGE=//p' "$copy/images.env")
change images.env "s|^PROTEODESK_HBBR_IMAGE=.*|PROTEODESK_HBBR_IMAGE=$name|"
new_sums
refused 'another image under the name' 'is not the one of the bundle' update
refused 'another image under the name, at the installation' 'is not the one of the bundle' install_again
without offline.sh '/is not the one of the bundle/d'
new_sums
accepted 'another image under the name' install_again
[ "$(server)" = "$server_before" ] || wrong 'the server is not as before'

# These tries loaded images of the bundle. The update has to load them itself.
comm -13 <(echo "$images_before") <(images) | cut -d ' ' -f 1 | xargs --no-run-if-empty docker image rm
[ "$(images)" = "$images_before" ] || wrong 'the images are not as before'
echo "$count checks passed"
