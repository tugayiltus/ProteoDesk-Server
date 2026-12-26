set -e
trap 'exit 0' TERM
rm -f /tmp/healthy
last=$(psql -XAtq -c 'SELECT coalesce(max(version), 0) FROM _sqlx_migrations')
# Like the real service, an old version does not start on a newer database.
[ "$last" -le "$MIGRATION" ] || { echo "the database is newer" >&2; exit 1; }
if [ "$last" -lt "$MIGRATION" ]; then
    psql -Xq -v ON_ERROR_STOP=1 --single-transaction \
        -c "ALTER TABLE notes RENAME COLUMN text TO content" \
        -c "INSERT INTO _sqlx_migrations VALUES ($MIGRATION, true)"
fi
sleep 3
[ "$HEALTHY" = no ] || touch /tmp/healthy
while :; do sleep 1; done
