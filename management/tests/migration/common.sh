# shellcheck shell=bash
# What run.sh and clients.sh share. They build images, start and remove containers and run the scripts as root, so they are
# only for a test computer. A line "PASS broken: ..." shows that a check fails when the thing it looks at is broken.
MANAGEMENT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
FILES=$MANAGEMENT/tests/migration
# The image of the original project, as in ../lab/compose.yaml.
STOCK=rustdesk/rustdesk-server@sha256:8ecdab65deb7c84652a626380e31d11a8f1fbafd97916d57f95c20628f943c00
PROJECT=proteodesk-migration-test
IMAGE=proteodesk-migration-test
work=$(mktemp -d)
: >"$work/last"
# Only root may change the folders above the servers. Everybody may look, so that the checks need no rights.
area=$(sudo mktemp -d)
sudo chmod 755 "$area"
site=$area/site
backups=$area/backups
sudo mkdir "$backups"
data=$site/data

compose() { sudo docker compose --project-directory "$site" --file "$site/compose.yaml" --env-file "$site/.env" --env-file "$site/images.env" "$@"; }
remove_all() {
    [ ! -e "$site/compose.yaml" ] || compose down --volumes --remove-orphans >/dev/null 2>&1 || true
    sudo rm -rf "${area:?}" "${work:?}"
}
check() { # description, command...
    local what=$1
    shift
    if "$@"; then echo "PASS $what"; else echo "FAIL $what"; exit 1; fi
}
broken() { # description, command that must fail...
    local what=$1
    shift
    if "$@"; then echo "FAIL broken: $what"; exit 1; else echo "PASS broken: $what"; fi
}
is() { [ "$1" = "$2" ] || { echo "  expected: $2, found: $1"; return 1; }; }
says() { grep -qF -- "$1" "$work/last" || { echo "  not said: $1"; return 1; }; }
run_script() { # program, arguments...: keeps the output for the checks
    local code=0
    sudo "$@" 2>&1 | cat >"$work/last" || code=$?
    # Without the arguments: one of them can be a private key.
    { echo "--- exit code $code"; cat "$work/last"; } >>"$work/scripts.log"
    return "$code"
}
scripts=$MANAGEMENT/deploy
migration() { run_script "$scripts/oss-migrate.sh" "$@"; }
inventory() { run_script "$scripts/oss-inventory.sh" "$@"; }
refused() { # text of the message, command...
    local text=$1
    shift
    ! "$@" || { echo '  it was accepted'; return 1; }
    says "$text"
}
peers() { sudo python3 "$FILES/peers.py" "$1" "$2/db_v2.sqlite3" "${@:3}"; }
service() { python3 "$FILES/service.py" "$@"; }
sql() { compose exec -T database psql -XAtq -v ON_ERROR_STOP=1 -U desk -d desk -c "$1"; }
# Every file of the server with its checksum. "-shm" is only a cache of SQLite.
fingerprint() { sudo sh -c 'cd "$1" && find . -type f ! -name "*-shm" | LC_ALL=C sort | xargs sha256sum' sh "$1"; }
public_key() { sudo cat "$1/id_ed25519.pub"; }

build_management() {
    export CARGO_TARGET_DIR=$MANAGEMENT/api/target
    (cd "$MANAGEMENT/api" && cargo build --locked --bin proteodesk-management)
    mkdir "$work/image"
    cp "$CARGO_TARGET_DIR/debug/proteodesk-management" /etc/ssl/certs/ca-certificates.crt "$work/image/"
    docker build --quiet --file "$MANAGEMENT/tests/recovery/Dockerfile" --tag "$IMAGE" "$work/image" >/dev/null
}
set_site() { sudo sed -i "s|^$1=.*|$1=$2|" "$site/.env"; }
install_site() { # image of hbbs and hbbr, network of the clients
    sudo mkdir -p "$data"
    sudo cp "$FILES/compose.yaml" "$site/"
    printf '%s\n' "POSTGRES_PASSWORD=$(openssl rand -hex 16)" RELAY=hbbr:21117 ALWAYS_USE_RELAY=N "CLIENT_NETWORK=$2" | sudo tee "$site/.env" >/dev/null
    printf '%s\n' "PROTEODESK_MANAGEMENT_IMAGE=$IMAGE" "PROTEODESK_HBBS_IMAGE=$1" "PROTEODESK_HBBR_IMAGE=$1" | sudo tee "$site/images.env" >/dev/null
    compose up --detach --wait --wait-timeout 120 database management >/dev/null 2>&1
    service setup "$(compose exec -T management proteodesk-management setup-code 2>/dev/null)"
}
