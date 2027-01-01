# Runs in a container that a person described, as the user of its image. $1 says what to do. The
# same for MySQL and MariaDB.
set -eo pipefail

# A setting of the image, which can also be the name of a file.
setting() {
    local file="$1_FILE"
    if [ -n "${!1:-}" ]; then
        printf '%s' "${!1}"
    elif [ -n "${!file:-}" ]; then
        cat "${!file}"
    fi
}
either() {
    local value
    value=$(setting "MARIADB_$1")
    [ -n "$value" ] || value=$(setting "MYSQL_$1")
    printf '%s' "$value"
}
user=root
MYSQL_PWD=$(either ROOT_PASSWORD)
if [ -z "$MYSQL_PWD$(either ALLOW_EMPTY_ROOT_PASSWORD)$(either ALLOW_EMPTY_PASSWORD)" ]; then
    # Nobody knows the password of `root`, so this is only about what the app's own user may see.
    user=$(either USER)
    MYSQL_PWD=$(either PASSWORD)
fi
export MYSQL_PWD
unset MYSQL_HOST MYSQL_TCP_PORT

client=$(command -v mariadb || command -v mysql)
if [ -n "${LSIO_FIRST_PARTY:-}" ]; then
    # In the image of linuxserver.io, the password is only for the network. From here, `root` has none
    # unless somebody gave it one. While the image sets itself up, it answers like the finished server.
    if grep -qs -e '--init-file=/tmp/[t]mp' /proc/[0-9]*/cmdline; then
        echo "The database is not set up yet." >&2
        exit 1
    fi
    if MYSQL_PWD='' "$client" -u root -h localhost -e 'SELECT 1' > /dev/null 2>&1; then
        user=root MYSQL_PWD=
    fi
fi

# An error is only its reason. MariaDB would repeat the whole command.
short_errors=()
[[ $client != */mariadb ]] || short_errors=(--loose-skip-print-query-on-error)
# After so many seconds without a table that an app has locked, the database says what is wrong. Else it
# waits for a year. MariaDB can use a whole core meanwhile, so it does not look as if nothing moves.
patience=${PODNEST_LOCK_LIMIT:-600}
# The most that fits in one command. A row of a copy is one, with two letters for each byte of a file.
largest=1073741824
sql() {
    "$client" -u "$user" -h localhost --binary-mode --max-allowed-packet="$largest" \
        "${short_errors[@]}" --default-character-set=utf8mb4 -N -B \
        --init-command="SET SESSION lock_wait_timeout = $patience" "$@"
}

# The dump program of MariaDB has no such limit, so each table is opened once before.
all_open() {
    local name list=
    for name in "${names[@]}"; do list+="${list:+, }$(quoted "$name")"; done
    [ -n "$list" ] || return 0
    # Raw, because a name can have a backslash.
    sql --raw <<SQL | sql
SELECT CONCAT('SELECT 1 FROM \`', REPLACE(table_schema, '\`', '\`\`'), '\`.\`',
    REPLACE(table_name, '\`', '\`\`'), '\` LIMIT 0;')
FROM information_schema.tables
WHERE table_schema IN ($list) AND table_type NOT IN ('VIEW', 'SYSTEM VIEW');
SQL
}

dump() {
    local program options=()
    all_open
    program=$(command -v mariadb-dump || command -v mysqldump)
    [[ "$("$program" --version)" == *MariaDB* ]] || options=(--set-gtid-purged=OFF)
    "$program" -u "$user" -h localhost --no-tablespaces "${options[@]}" --single-transaction \
        --max-allowed-packet="$largest" --routines --events --triggers --hex-blob \
        --default-character-set=utf8mb4 \
        --databases -- "${names[@]}"
}

# What `look` printed: the databases, an empty line, and the accounts that views and programs in the
# databases belong to.
names=()
owners=()
if [ -n "$PODNEST_ABOUT" ]; then
    mapfile -t names < <(printf '%s\n' "$PODNEST_ABOUT" | sed '/^$/,$d')
    mapfile -t owners < <(printf '%s\n' "$PODNEST_ABOUT" | sed '1,/^$/d')
fi

spare=${TMPDIR:-/tmp}/podnest-restore

# How much the server takes in one command. Only an administrator may change it.
set_limit() {
    sql -e "SET GLOBAL max_allowed_packet = $1" 2> /dev/null || true
}

quoted() {
    local value=${1//\\/\\\\}
    printf "'%s'" "${value//\'/\'\'}"
}

case $1 in
ready)
    # While the image sets itself up, it answers on its socket only.
    port=$(sql -e 'SELECT @@port')
    exec "$client" -u "$user" -h 127.0.0.1 -P "$port" --protocol=TCP -e 'SELECT 1'
    ;;
look)
    hidden="('information_schema', 'performance_schema', 'mysql', 'sys')"
    sql <<SQL
SELECT schema_name FROM information_schema.schemata WHERE schema_name NOT IN $hidden ORDER BY 1;
SELECT '';
SELECT DISTINCT definer FROM (
    SELECT definer FROM information_schema.views WHERE table_schema NOT IN $hidden
    UNION SELECT definer FROM information_schema.triggers WHERE trigger_schema NOT IN $hidden
    UNION SELECT definer FROM information_schema.routines WHERE routine_schema NOT IN $hidden
    UNION SELECT definer FROM information_schema.events WHERE event_schema NOT IN $hidden
) found ORDER BY 1;
SQL
    ;;
dump)
    # Compressed, because that also adds a checksum which `load` can test.
    dump | gzip
    ;;
prepare)
    # Only in the container of a check: nobody can sign in to these, but a view needs its owner.
    for owner in "${owners[@]}"; do
        account="$(quoted "${owner%@*}")@$(quoted "${owner##*@}")"
        sql -e "CREATE USER IF NOT EXISTS $account IDENTIFIED BY '$(head -c 24 /dev/urandom | base64)';
            GRANT ALL ON *.* TO $account"
    done
    ;;
load)
    # The whole copy is tested before anything is removed: its checksum, the line that the dump program
    # writes last, and whether the server and its memory are large enough for its largest row.
    file=$(mktemp "$spare.XXXXXX")
    trap 'rm -f "$file"' EXIT
    cat > "$file"
    gzip -t "$file"
    if [[ "$(gzip -dc "$file" | tail -n 1)" != "-- Dump completed"* ]]; then
        echo "The copy is not complete." >&2
        exit 1
    fi
    limit=$(sql -e 'SELECT @@global.max_allowed_packet')
    trap 'rm -f "$file"; set_limit "$limit"' EXIT
    set_limit "$largest"
    longest=$(longest_line "$file")
    most=$(sql -e 'SELECT @@max_allowed_packet')
    fits "$longest" "$most" || exit 1
    for name in "${names[@]}"; do
        sql -e "DROP DATABASE IF EXISTS \`${name//\`/\`\`}\`"
    done
    gzip -dc "$file" | sql
    ;;
begin)
    # What an interrupted try may have left behind.
    rm -f "$spare".*
    ;;
finish) ;;
check)
    dump > /dev/null
    ;;
esac
