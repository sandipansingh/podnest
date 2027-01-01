# Runs in a container that a person described, as the user of its image. $1 says what to do.
set -e

# A setting of the image, which can also be the name of a file.
setting() {
    eval "value=\${$1:-} file=\${$1_FILE:-}"
    if [ -z "$value" ] && [ -n "$file" ]; then value=$(cat "$file"); fi
    printf '%s' "$value"
}
PGUSER=$(setting POSTGRES_USER)
PGUSER=${PGUSER:-postgres}
PGPASSWORD=$(setting POSTGRES_PASSWORD)
main=$(setting POSTGRES_DB)
main=${main:-$PGUSER}
export PGUSER PGPASSWORD
unset PGHOST PGHOSTADDR PGDATABASE PGSERVICE
# A project can choose another port. The running server writes it in this line of its file.
port=$(sed -n 4p "${PGDATA:-/var/lib/postgresql/data}/postmaster.pid" 2> /dev/null || true)
if [ -n "$port" ]; then export PGPORT="$port"; fi
# Only what PostgreSQL itself brings is found by a short name. In old versions, every account can put
# functions where the administrator would find them.
export PGOPTIONS='-c search_path='

sql() { psql -XAtq -v ON_ERROR_STOP=1 -d template1 -v about="$PODNEST_ABOUT" "$@"; }

drop() {
    sql -v name="$1" > /dev/null <<'SQL'
SET client_min_messages = error;
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = :'name';
DROP DATABASE IF EXISTS :"name";
SQL
}

# The names of its own spare databases.
own='^podnest_restore_(new|old)_[0-9]+$'

drop_all() {
    left=$(sql -c "SELECT datname FROM pg_database WHERE datname ~ '$own'")
    for name in $left; do drop "$name"; done
}

create() {
    sql -v part="$PODNEST_PART" -v new="$1" > /dev/null <<'SQL'
SELECT format('CREATE DATABASE %I TEMPLATE template0 %s', :'new', d->>'options')
    FROM json_array_elements(:'about'::json->'databases') d WHERE d->>'name' = :'part' \gexec
SQL
}

case $1 in
ready)
    # While the image sets itself up, it answers on its socket only.
    exec pg_isready -q -h 127.0.0.1 -d template1
    ;;
main)
    printf '%s\n%s\n' "$PGUSER" "$main"
    ;;
look)
    # Every server has a database with this name. It only counts if somebody uses it.
    skip=
    if [ "$main" != postgres ]; then
        used=$(psql -XAtq -d postgres -c "SELECT 1 FROM pg_class c JOIN pg_namespace n
            ON n.oid = c.relnamespace WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
            LIMIT 1" 2> /dev/null || echo 1)
        [ -n "$used" ] || skip=postgres
    fi
    sql -v skip="$skip" -v own="$own" <<'SQL'
WITH found AS (
    SELECT d.oid, d.datname, d.datacl, to_json(d) AS row FROM pg_database d
    WHERE datallowconn AND NOT datistemplate AND datname <> :'skip'
        AND datname !~ :'own'
)
SELECT json_build_object(
    'databases', (SELECT coalesce(json_agg(json_build_object(
        'name', d.datname,
        'options', concat_ws(' ',
            format('OWNER %I ENCODING %L LC_COLLATE %L LC_CTYPE %L CONNECTION LIMIT %s',
                pg_get_userbyid(o.datdba), pg_encoding_to_char(o.encoding),
                d.row->>'datcollate', d.row->>'datctype', o.datconnlimit),
            CASE d.row->>'datlocprovider'
                WHEN 'i' THEN format('LOCALE_PROVIDER icu ICU_LOCALE %L',
                    coalesce(d.row->>'datlocale', d.row->>'daticulocale'))
                WHEN 'b' THEN format('LOCALE_PROVIDER builtin BUILTIN_LOCALE %L',
                    d.row->>'datlocale')
            END,
            CASE WHEN d.row->>'daticurules' <> '' THEN
                format('ICU_RULES %L', d.row->>'daticurules') END),
        'has_rights', d.datacl IS NOT NULL,
        'rights', (SELECT coalesce(json_agg(json_build_object(
            'who', CASE a.grantee WHEN 0 THEN NULL ELSE pg_get_userbyid(a.grantee) END,
            'what', a.privilege_type, 'gives', a.is_grantable)), '[]')
            FROM aclexplode(d.datacl) a)
    ) ORDER BY d.datname), '[]') FROM found d JOIN pg_database o ON o.oid = d.oid),
    'roles', (SELECT coalesce(json_agg(json_build_object(
        'name', r.rolname,
        'options', concat_ws(' ',
            CASE WHEN r.rolsuper THEN 'SUPERUSER' END,
            CASE WHEN r.rolcreatedb THEN 'CREATEDB' END,
            CASE WHEN r.rolcreaterole THEN 'CREATEROLE' END,
            CASE WHEN NOT r.rolinherit THEN 'NOINHERIT' END,
            CASE WHEN r.rolcanlogin THEN 'LOGIN' END,
            CASE WHEN r.rolreplication THEN 'REPLICATION' END,
            CASE WHEN r.rolbypassrls THEN 'BYPASSRLS' END,
            format('CONNECTION LIMIT %s', r.rolconnlimit)),
        'member_of', (SELECT coalesce(json_agg(g.rolname), '[]') FROM pg_auth_members m
            JOIN pg_roles g ON g.oid = m.roleid WHERE m.member = r.oid)
    ) ORDER BY r.rolname), '[]') FROM pg_roles r WHERE r.rolname !~ '^pg_'),
    'settings', (SELECT coalesce(json_agg(json_build_object(
        'database', d.datname,
        'role', CASE s.setrole WHEN 0 THEN NULL ELSE pg_get_userbyid(s.setrole) END,
        -- Any role can choose its own, so each word is quoted: this runs as the administrator later.
        'set', format('%I TO %s', split_part(line, '=', 1),
            CASE WHEN split_part(line, '=', 1) IN ('search_path', 'temp_tablespaces',
                'local_preload_libraries', 'session_preload_libraries', 'shared_preload_libraries',
                'unix_socket_directories')
            THEN coalesce((SELECT string_agg(quote_literal(CASE WHEN m[1] LIKE '"%'
                    THEN replace(substr(m[1], 2, length(m[1]) - 2), '""', '"') ELSE m[1] END), ', ')
                FROM regexp_matches(substr(line, strpos(line, '=') + 1),
                    '("(?:[^"]|"")*"|[^",\s]+)', 'g') m), quote_literal(''))
            ELSE quote_literal(substr(line, strpos(line, '=') + 1)) END))), '[]')
        FROM pg_db_role_setting s LEFT JOIN found d ON d.oid = s.setdatabase, unnest(s.setconfig) line
        WHERE s.setdatabase = 0 OR d.oid IS NOT NULL)
);
SQL
    ;;
import)
    drop "$PODNEST_PART"
    create "$PODNEST_PART"
    owner=$(sql -v part="$PODNEST_PART" <<'SQL'
SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname = :'part';
SQL
    )
    # A file of plain SQL may use short names.
    unset PGOPTIONS
    sh -c "$PODNEST_IMPORT" import "$PODNEST_IMPORT" "$PGUSER" "$PODNEST_PART"
    # Everything belongs to the administrator now. An app that has its own account, which the database
    # belongs to, could not use its tables.
    PGDATABASE=$PODNEST_PART psql -XAtq -v ON_ERROR_STOP=1 -v owner="$owner" > /dev/null <<'SQL'
SELECT format('ALTER %s OWNER TO %I', what, :'owner') FROM (
    SELECT 1 AS turn, 'pg_namespace'::regclass AS class, oid, format('SCHEMA %I', nspname) AS what
        FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname NOT IN ('information_schema', 'public')
    UNION ALL SELECT 2, 'pg_class'::regclass, c.oid, format('%s %s', CASE relkind
            WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' WHEN 'S' THEN 'SEQUENCE'
            WHEN 'f' THEN 'FOREIGN TABLE' ELSE 'TABLE' END, c.oid::regclass)
        FROM pg_class c WHERE relkind IN ('r', 'p', 'v', 'm', 'S', 'f') AND NOT EXISTS (
            -- It follows its table.
            SELECT FROM pg_depend WHERE classid = 'pg_class'::regclass AND objid = c.oid
                AND deptype IN ('a', 'i') AND relkind = 'S')
    UNION ALL SELECT 3, 'pg_proc'::regclass, oid, format('ROUTINE %s', oid::regprocedure) FROM pg_proc
    UNION ALL SELECT 4, 'pg_type'::regclass, t.oid, format('TYPE %s', t.oid::regtype)
        FROM pg_type t LEFT JOIN pg_class c ON c.oid = t.typrelid
        WHERE typtype IN ('e', 'd', 'r') OR typtype = 'c' AND c.relkind = 'c'
) all_of_it WHERE :'owner' <> current_user AND oid >= 16384 AND NOT EXISTS (
    SELECT FROM pg_depend WHERE classid = class AND objid = all_of_it.oid AND deptype = 'e')
ORDER BY turn, oid \gexec
SQL
    ;;
dump)
    # Not as an argument, because a name with "=" would be read as an address.
    PGDATABASE=$PODNEST_PART exec pg_dump --format=custom
    ;;
begin | prepare)
    # What an interrupted try may have left behind.
    drop_all
    # Those that are there stay as they are, with their passwords.
    sql > /dev/null <<'SQL'
SET client_min_messages = error;
CREATE TEMP TABLE missing AS SELECT r->>'name' AS name, r->>'options' AS options, r->'member_of' AS groups
    FROM json_array_elements(:'about'::json->'roles') r
    WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = r->>'name');
SELECT format('CREATE ROLE %I %s', name, options) FROM missing \gexec
SELECT format('GRANT %I TO %I', g.value, name) FROM missing, json_array_elements_text(groups) g
    WHERE EXISTS (SELECT FROM pg_roles WHERE rolname = g.value) \gexec
SELECT format('ALTER ROLE %I SET %s', s->>'role', s->>'set')
    FROM json_array_elements(:'about'::json->'settings') s
    WHERE s->>'database' IS NULL AND s->>'role' IN (SELECT name FROM missing) \gexec
SQL
    ;;
load)
    # Into a new database, so that nothing changes if it does not work.
    new=podnest_restore_new_$PODNEST_NUMBER
    finish() {
        sql -v part="$PODNEST_PART" -v new="$new" > /dev/null <<'SQL'
SET client_min_messages = error;
SELECT format('REVOKE ALL ON DATABASE %I FROM PUBLIC', :'new')
    FROM json_array_elements(:'about'::json->'databases') d
    WHERE d->>'name' = :'part' AND (d->>'has_rights')::boolean \gexec
SELECT format('GRANT %s ON DATABASE %I TO %s', a->>'what', :'new', coalesce(quote_ident(a->>'who'), 'PUBLIC'))
        || CASE WHEN (a->>'gives')::boolean THEN ' WITH GRANT OPTION' ELSE '' END
    FROM json_array_elements(:'about'::json->'databases') d, json_array_elements(d->'rights') a
    WHERE d->>'name' = :'part' \gexec
SELECT CASE WHEN s->>'role' IS NULL THEN format('ALTER DATABASE %I', :'new')
        ELSE format('ALTER ROLE %I IN DATABASE %I', s->>'role', :'new') END
        || ' SET ' || (s->>'set')
    FROM json_array_elements(:'about'::json->'settings') s WHERE s->>'database' = :'part' \gexec
SQL
    }
    create "$new"
    # It sets search_path by itself. Some extensions, such as those of PostGIS, add to the usual one.
    if ! PGOPTIONS= pg_restore -d "$new" --exit-on-error || ! finish; then
        drop "$new"
        exit 1
    fi
    ;;
finish)
    # All of them at once. Whoever is connected keeps the names from changing, and apps connect again
    # at once, so they are sent away until it is done.
    names="SELECT d->>'name' AS name, n FROM json_array_elements(:'about'::json->'databases')
        WITH ORDINALITY AS t(d, n)"
    while :; do
        sql > /dev/null 2>&1 <<SQL || true
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname IN (SELECT name FROM ($names) x);
SQL
        sleep 0.2
    done &
    sender=$!
    swap() {
        sql > /dev/null <<SQL
BEGIN;
SELECT format('ALTER DATABASE %I RENAME TO %I', name, 'podnest_restore_old_' || n) FROM ($names) x
    WHERE EXISTS (SELECT FROM pg_database WHERE datname = name) \gexec
SELECT format('ALTER DATABASE %I RENAME TO %I', 'podnest_restore_new_' || n, name) FROM ($names) x \gexec
COMMIT;
SQL
    }
    done=
    swap || swap || done=no
    kill "$sender"
    wait "$sender" 2> /dev/null || true
    if [ -n "$done" ]; then
        drop_all
        exit 1
    fi
    # One that cannot go, such as for a replica, takes only room.
    drop_all || true
    ;;
check)
    # Reads every row, and throws the result away.
    names=$(sql <<'SQL'
SELECT d->>'name' FROM json_array_elements(:'about'::json->'databases') d;
SQL
    )
    printf '%s\n' "$names" | while IFS= read -r name; do
        PGDATABASE=$name pg_dump < /dev/null > /dev/null || exit 1
    done
    ;;
esac
