# shellcheck shell=bash
# What setup.sh, preflight.sh, backup.sh, restore.sh, make-bundle.sh and offline.sh share. Not a program of its own.
# An installation is the folder that the update helper knows: compose.yaml, .env, images.env, keys and data, with the
# services database, management, hbbs and hbbr. The key that seals secrets is keys/secrets.key. start.yaml and updates
# are there too when setup.sh made the folder.

FORMAT=1
PARTS=(compose.yaml start.yaml .env images.env keys data updates)
SEALING_KEY=keys/secrets.key
BACKUP_FILES=(database.dump files.tar manifest row-counts)
SUMS=SHA256SUMS
# hbbs and hbbr read this pair, and every client knows the public key.
SERVER_KEY=id_ed25519
WRITERS='management|hbbs'
HEALTHY_WITHIN_SECONDS=300
DATABASE_WITHIN_SECONDS=120
# Of compose.yaml and the images: the name of the project and the users of the services.
PROJECT=proteodesk
MANAGEMENT_USER=10001
SERVERS_USER=10002
CONSOLE_USER=10003
DEFAULT_INSTALLATION=/srv/proteodesk

fail() {
    echo "error: $*" >&2
    exit 1
}

# Runs docker compose for the installation in $1.
compose_in() {
    local folder=$1 name env_files=()
    shift
    for name in .env images.env; do
        [ ! -e "$folder/$name" ] || env_files+=(--env-file "$folder/$name")
    done
    docker compose --project-directory "$folder" --file "$folder/compose.yaml" ${env_files[@]+"${env_files[@]}"} "$@"
}
compose() { compose_in "$installation" "$@"; }
# Runs a script in the container of the database, which knows its own user and name. The input goes to the script.
in_database() { # script, arguments...
    local script=$1
    shift
    compose exec -T database sh -c "$script" sh "$@"
}

# One value of an env file.
setting() { sed -n "s/^$1=//p" "$2"; } # name, file

# In a bundle of make-bundle.sh every program starts with this check, before it loads or changes anything.
ARCHITECTURE=architecture
check_bundle() { # folder
    local additional
    [ -f "$1/$SUMS" ] || fail "the bundle is not complete: $SUMS is missing. Nothing was changed"
    additional=$(cd "$1" && LC_ALL=C comm -13 <(sed 's/^[0-9a-f]*  //' "$SUMS" | LC_ALL=C sort) <(find . ! -type d ! -path "./$SUMS" | LC_ALL=C sort) | paste -sd ' ')
    [ -z "$additional" ] || fail "the bundle has files that do not belong to it: $additional. Nothing was changed"
    (cd "$1" && sha256sum --check --strict --quiet "$SUMS") >&2 || fail 'a file of the bundle is missing, damaged or changed. Nothing was changed'
}

need_root() {
    [ "$(id -u)" = 0 ] || fail 'run this as root: the files of the server belong to several users'
}

# The IDs of the keys in a key file, the current one first, as the management service makes them. Never the keys.
key_ids() {
    local line
    while IFS= read -r line || [ -n "$line" ]; do
        line=${line//[[:space:]]/}
        [[ $line =~ ^[0-9a-fA-F]{64}$ ]] || return 1
        printf 'key id:%s' "${line,,}" | sha256sum | cut -c1-16
    done <"$1"
}

# These run in the container of the database.
MIGRATION_OF=$(cat <<'END'
psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c 'SELECT coalesce(max(version), 0) FROM _sqlx_migrations WHERE success'
END
)
KEYS_IN_USE=$(cat <<'END'
psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c 'SELECT DISTINCT key_id FROM sealed_secrets ORDER BY 1'
END
)
TABLES=$(cat <<'END'
psql -XAtq -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -c "SELECT count(*) FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema')"
END
)
# One line for each table: its name and how many rows it has.
ROW_COUNTS=$(cat <<'END'
psql -XAtq -F ' ' -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "${1:-$POSTGRES_DB}" -f - <<'SQL'
SELECT format('%I.%I', schemaname, tablename),
    (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I.%I', schemaname, tablename), false, true, '')))[1]
FROM pg_tables WHERE schemaname NOT IN ('pg_catalog', 'information_schema')
ORDER BY schemaname COLLATE "C", tablename COLLATE "C";
SQL
END
)
DUMP=$(cat <<'END'
pg_dump --format=custom -U "$POSTGRES_USER" "$POSTGRES_DB"
END
)
LOAD=$(cat <<'END'
set -e
dropdb --if-exists --force -U "$POSTGRES_USER" "$1"
createdb -U "$POSTGRES_USER" --template=template0 "$1"
pg_restore --exit-on-error -U "$POSTGRES_USER" -d "$1"
END
)
DROP=$(cat <<'END'
dropdb --if-exists --force -U "$POSTGRES_USER" "$1"
END
)

bundle=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if [ -e "$bundle/$ARCHITECTURE" ] || [ -e "$bundle/$SUMS" ]; then check_bundle "$bundle"; fi
