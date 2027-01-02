//! PostgreSQL, from its official image: <https://hub.docker.com/_/postgres>
//!
//! Inside the container, the image lets every user in without a password over the local socket. So
//! only `set_password` has a password in its command.

use std::collections::BTreeMap;

use podnest_core::{ContainerCommand, ContainerSpec, Extras, Mount, Result, Secret};
use url::Url;

use super::{DatabaseEngine, DbSpec, LOCK_LIMIT, Rules};
use crate::{Label, Provider, http::set_login};

inventory::submit! {
    Provider::<dyn DatabaseEngine> {
        id: "postgres",
        name: "PostgreSQL",
        label: Label::Stable,
        fields: &[],
        open: |_| Ok(Box::new(Postgres)),
    }
}

struct Postgres;

/// Fills a new database first and swaps it in at the end, so a damaged copy changes nothing.
/// `template1` is there in every PostgreSQL, and `template0` is always empty.
///
/// A copy names users that may use its tables, but does not hold them. On a new server they are
/// missing, so they are made, without a login: whoever needs one gives it a password.
const RESTORE: &str = r#"
set -e
user=$1 database=$2 new=podnest_restore
# Without search_path, only what PostgreSQL itself brings is found.
export PGOPTIONS="-c lock_timeout=${LOCK_LIMIT}s -c lc_messages=C -c search_path="
folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
start=$folder/start all=$folder/all main=$folder/main late=$folder/late own=$folder/own log=$folder/log
drop() { dropdb -U "$user" --maintenance-db=template1 --if-exists --force -- "$1"; }
sql() { psql -XqU "$user" -d template1 -v ON_ERROR_STOP=1 -v user="$user" "$@"; }
rename() {
    sql -v from="$1" -v to="$2" <<'SQL'
ALTER DATABASE :"from" RENAME TO :"to";
SQL
}
name_now=$new
fail() { drop "$name_now"; exit 1; }

# The list of what the copy holds is at its beginning, and is read until it is whole. A damaged copy has
# none, and fails below.
: > "$start"
size=1 before=0 listed=
while [ "$size" -le 256 ]; do
    dd bs=1M count="$size" iflag=fullblock 2> /dev/null >> "$start"
    now=$(wc -c < "$start")
    if [ "$now" = "$before" ]; then break; fi
    if pg_restore --list "$start" > "$all" 2> /dev/null; then listed=yes; break; fi
    before=$now size=$((size * 2))
done
# What can name other users, and the triggers that always come after it.
named='^[0-9]+; [0-9]+ [0-9]+ (ACL|DEFAULT ACL|POLICY|USER MAPPING|EVENT TRIGGER|COMMENT .*(POLICY|EVENT TRIGGER)) '
if [ -n "$listed" ] && grep -E "$named" "$all" > "$late"; then
    grep -vE "$named" "$all" > "$main"
    set -- --use-list="$main"
else
    late=
    set --
fi

drop "$new"
# One that was cut off can have left its database under another name.
mark='An unfinished restore of Podnest. It can be deleted.'
sql -At -v mark="$mark" -v database="$database" > "$folder/old" <<'SQL'
SELECT datname FROM pg_database
    WHERE shobj_description(oid, 'pg_database') = :'mark' AND datname <> :'database';
SQL
while IFS= read -r name; do drop "$name"; done < "$folder/old"
createdb -U "$user" --maintenance-db=template1 --template=template0 "$new"
# Who may connect is set below, when it is complete.
sql -v new="$new" -v mark="$mark" <<'SQL'
REVOKE ALL ON DATABASE :"new" FROM PUBLIC;
COMMENT ON DATABASE :"new" IS :'mark';
SQL
# It sets search_path by itself. Some extensions, such as those of PostGIS, add to the usual one.
if ! cat "$start" - | PGOPTIONS="${PGOPTIONS% -c search_path=}" \
    pg_restore -U "$user" -d "$new" --no-owner --exit-on-error "$@"; then fail; fi

if [ -n "$late" ]; then
    pg_restore --no-owner --use-list="$late" -f "$folder/sql" "$start" || fail
    last=
    while ! psql -XqU "$user" -d "$new" -v ON_ERROR_STOP=1 -1 -f "$folder/sql" > /dev/null 2> "$log"; do
        role=$(sed -n 's/^.*ERROR:  role "\(.*\)" does not exist$/\1/p' "$log")
        if [ -z "$role" ] || [ "$role" = "$last" ]; then cat "$log" >&2; fail; fi
        last=$role
        sql -v role="$role" <<'SQL' || fail
CREATE ROLE :"role" NOLOGIN;
SQL
    done
fi

# Who may connect is only known from the old database. Without one, everybody may, as in every new
# database.
sql -v new="$new" -v database="$database" > /dev/null <<'SQL' || fail
SELECT format('GRANT CONNECT, TEMPORARY ON DATABASE %I TO PUBLIC', :'new')
    WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = :'database' AND datacl IS NOT NULL) \gexec
SELECT format('GRANT %s ON DATABASE %I TO %s', a.privilege_type, :'new',
        CASE a.grantee WHEN 0 THEN 'PUBLIC' ELSE quote_ident(pg_get_userbyid(a.grantee)) END)
        || CASE WHEN a.is_grantable THEN ' WITH GRANT OPTION' ELSE '' END
    FROM pg_database d, aclexplode(d.datacl) a WHERE d.datname = :'database' \gexec
SQL

# The settings of the old database and how many may connect, as commands for the database $1.
settings_for() {
    sql -At -v name="$1" -v database="$database" <<'SQL'
SELECT format('ALTER DATABASE %I CONNECTION LIMIT %s;', :'name', datconnlimit)
    FROM pg_database WHERE datname = :'database' AND datconnlimit <> -1;
-- In some settings, each word of a list is quoted by itself.
SELECT CASE s.setrole WHEN 0 THEN format('ALTER DATABASE %I', :'name')
        ELSE format('ALTER ROLE %I IN DATABASE %I', pg_get_userbyid(s.setrole), :'name') END
        || format(' SET %s TO ', (SELECT string_agg(quote_ident(part), '.' ORDER BY n)
            FROM unnest(string_to_array(split_part(line, '=', 1), '.')) WITH ORDINALITY p(part, n)))
        || CASE WHEN split_part(line, '=', 1) IN ('search_path', 'temp_tablespaces',
                'local_preload_libraries', 'session_preload_libraries')
            THEN coalesce((SELECT string_agg(quote_literal(CASE WHEN m[1] LIKE '"%'
                    THEN replace(substr(m[1], 2, length(m[1]) - 2), '""', '"') ELSE m[1] END), ', ')
                FROM regexp_matches(substr(line, strpos(line, '=') + 1),
                    '("(?:[^"]|"")*"|[^",\s]+)', 'g') m), quote_literal(''))
            ELSE quote_literal(substr(line, strpos(line, '=') + 1)) END || ';'
    FROM pg_db_role_setting s JOIN pg_database d ON d.oid = s.setdatabase, unnest(s.setconfig) line
    WHERE d.datname = :'database';
SQL
}
settings_for "$new" > "$folder/before" && settings_for "$database" > "$folder/after" || fail
sql -f "$folder/before" > /dev/null || fail

# They are in the copy too, for the database of that time and under its name. pg_restore writes the
# commands, and they run as they are, so the new database gets that name while they do. What was set
# in the old database counts more, unless that is an empty one, which can have settings of its image.
from=
if [ -n "$listed" ] && pg_restore --create --list "$start" |
    grep -E '^[0-9]+; [0-9]+ [0-9]+ DATABASE PROPERTIES ' > "$own" &&
    pg_restore --create --no-owner --use-list="$own" -f "$folder/own.sql" "$start"; then
    from=$(sed -n 's/^;     dbname: //p' "$all" | head -n 1)
fi
filled=$(psql -XqAtU "$user" -d "$database" -c "SELECT count(*) FROM pg_class c
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE relkind IN ('r', 'p', 'v', 'm', 'f') AND nspname !~ '^pg_' AND nspname <> 'information_schema'
    AND NOT EXISTS (SELECT FROM pg_depend d
        WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e')" 2> /dev/null) ||
    filled=1
# Nothing here stops the restore, because the data matters more. A setting that this version does not
# know any more is left out. $1 has the commands of the old database.
set_own() {
    last=
    while :; do
        PGOPTIONS="$PGOPTIONS -c default_transaction_read_only=off -c session_preload_libraries= \
-c local_preload_libraries=" psql -XqU "$user" -d template1 -f "$folder/own.sql" > /dev/null 2> "$log" || true
        role=$(sed -n 's/^.*ERROR:  role "\(.*\)" does not exist$/\1/p' "$log" | head -n 1)
        if [ -z "$role" ] || [ "$role" = "$last" ]; then break; fi
        last=$role
        sql -v role="$role" <<'SQL' || break
CREATE ROLE :"role" NOLOGIN;
SQL
    done
    if [ "$filled" != 0 ]; then sql -f "$1" > /dev/null || true; fi
    # Nobody could delete it at the next restore.
    sql -v name="$from" <<'SQL' || true
ALTER DATABASE :"name" IS_TEMPLATE false;
SQL
    # A library that is not there keeps everybody out.
    if ! PGOPTIONS= PGDATABASE="$from" psql -XqU "$user" -c 'SELECT 1' > /dev/null 2>&1; then
        sql -v name="$from" > /dev/null <<'SQL' || true
SELECT CASE setrole WHEN 0 THEN format('ALTER DATABASE %I RESET ALL', :'name')
        ELSE format('ALTER ROLE %I IN DATABASE %I RESET ALL', pg_get_userbyid(setrole), :'name') END
    FROM pg_db_role_setting s JOIN pg_database d ON d.oid = s.setdatabase
    WHERE d.datname = :'name' \gexec
SQL
        sql -f "$1" > /dev/null || true
    fi
}
if [ -n "$from" ] && [ "$from" != "$database" ] &&
    [ "$(sql -At -v name="$from" <<'SQL'
SELECT count(*) FROM pg_database WHERE datname = :'name';
SQL
    )" = 0 ]; then
    settings_for "$from" > "$folder/before" || fail
    rename "$new" "$from" || fail
    name_now=$from
    set_own "$folder/before"
    # An app that still has the old name may have connected, and would keep it from changing back.
    tries=0
    until sql -v from="$from" -v to="$new" > /dev/null 2> "$log" <<'SQL'
SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = :'from';
ALTER DATABASE :"from" RENAME TO :"to";
SQL
    do
        tries=$((tries + 1))
        if [ "$tries" = 20 ]; then cat "$log" >&2; fail; fi
        sleep 0.2
    done
    name_now=$new
fi
# Without this, nobody would take it for a leftover.
sql -v new="$new" <<'SQL' || fail
COMMENT ON DATABASE :"new" IS NULL;
SQL
drop "$database"
rename "$new" "$database"
if [ "$from" = "$database" ]; then set_own "$folder/after"; fi
"#;

/// Files from elsewhere name users that are not here, and that is fine for who owns or may use a
/// table: all of it belongs to the user of this database. Anything else that fails is an error.
///
/// It runs as the database's user, because `psql` also runs programs that a file names.
pub(super) const IMPORT: &str = r#"
set -e
if [ "$(id -u)" = 0 ]; then exec su -s /bin/sh -c "$1" postgres import "$@"; fi
user=$2 database=$3
file=$(mktemp)
log=$(mktemp)
trap 'rm -f "$file" "$log"' EXIT
cat > "$file"
first() { head -c "$1" "$file" | tail -c "$2" | tr -d '\000'; }
fail() { printf '%s\n' "$1" >&2; exit 1; }
sql() { psql -XAtqU "$user" -v ON_ERROR_STOP=1 -v user="$user" -v database="$database" "$@"; }

ended=0
if [ "$(first 5 5)" = PGDMP ] || [ "$(first 262 5)" = ustar ]; then
    pg_restore --list "$file" > /dev/null
    pg_restore -U "$user" -d "$database" --no-owner --no-acl "$file" 2> "$log" || ended=$?
    # It ends like this when it went on after an error.
    if grep -q 'errors ignored on restore' "$log"; then ended=0; fi
else
    if head -n 5 "$file" | grep -qaE '^-- PostgreSQL database (cluster )?dump' &&
        ! tail -n 10 "$file" | grep -qaE '^-- PostgreSQL database (cluster )?dump complete'; then
        fail 'The file is not complete. Its end is missing.'
    fi
    psql -XqbU "$user" -d "$database" -f "$file" > /dev/null 2> "$log" || ended=$?
fi
LC_ALL=C awk '
    function known(error, sql) {
        if (error ~ /^role ".*" does not exist/)
            return sql ~ /^(DROP|GRANT|REVOKE|ALTER DEFAULT PRIVILEGES) / || sql ~ /^ALTER .* OWNER TO /
        if (error ~ /^(role|database) ".*" already exists/ || error == "schema \"public\" already exists")
            return 1
        if (error ~ /does not exist/) return sql ~ /^DROP / || sql ~ /^ALTER .* DROP (CONSTRAINT|DEFAULT|IDENTITY|EXPRESSION)/
        if (error ~ /^(cannot drop the currently open database|current user cannot be dropped)/)
            return 1
        if (error ~ /^unrecognized configuration parameter/) return sql ~ /^SET /
        return 0
    }
    function done(sql) {
        if (error != "" && !known(error, sql) && ++bad <= 3) print error
        error = ""
    }
    /ERROR:  / { done(""); error = $0; sub(/^.*ERROR:  /, "", error); next }
    /^Command was: / { sub(/^Command was: /, ""); done($0); next }
    /^psql:[^ ]* STATEMENT:  / { sub(/^[^ ]* STATEMENT:  /, ""); done($0); next }
    END {
        done("")
        if (bad > 3) print "And " bad - 3 " more errors."
        exit bad > 0
    }' "$log" >&2
if [ "$ended" != 0 ]; then tail -n 5 "$log" >&2; exit 1; fi

# A file can make a database of its own and fill that.
filled() {
    sql -d "$1" -c "SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'
        -- An index or a type is not listed as part of the extension that made it.
        AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
        AND NOT EXISTS (SELECT FROM pg_depend d
            WHERE d.classid = 'pg_class'::regclass AND d.objid = c.oid AND d.deptype = 'e')"
}
all=$(sql -d template1 -c "SELECT datname FROM pg_database WHERE NOT datistemplate ORDER BY datname")
found= count=0
while IFS= read -r name; do
    if [ "$(filled "$name")" != 0 ]; then
        found=$name count=$((count + 1))
        names="${names:+$names, }$name"
    fi
done <<END
$all
END
if [ "$count" = 0 ]; then fail 'There are no tables in this file.'; fi
if [ "$count" != 1 ]; then
    fail "The file holds several databases: $names. Export only the one that you want."
fi
if [ "$found" != "$database" ]; then
    sql -d template1 -v found="$found" <<'SQL'
DROP DATABASE :"database" WITH (FORCE);
ALTER DATABASE :"found" RENAME TO :"database";
SQL
fi

# Users that the file made are not there in the real database.
rules=$(sql -d "$database" <<'SQL'
SELECT string_agg(DISTINCT quote_ident(rolname), ', ')
FROM pg_policy, unnest(polroles) role JOIN pg_roles ON pg_roles.oid = role
WHERE rolname <> :'user';
SQL
)
if [ -n "$rules" ]; then
    fail "The file has rules for the rows of tables that name other users: $rules. They would be lost."
fi
sql -d "$database" > /dev/null <<'SQL'
SELECT format('REASSIGN OWNED BY %I TO %I', rolname, :'user') FROM pg_roles
WHERE rolname <> :'user' AND rolname !~ '^pg_' \gexec
SELECT format('DROP OWNED BY %I', rolname) FROM pg_roles
WHERE rolname <> :'user' AND rolname !~ '^pg_' \gexec
SQL
"#;

const SET_PASSWORD: &str =
    r#"printf '%s' "$PODNEST_SQL" | psql -Xq -U "$1" -d template1 -v ON_ERROR_STOP=1"#;

/// `pg_dump` ignores `lock_timeout`, it has an option of its own.
const DUMP: &str =
    r#"exec pg_dump --lock-wait-timeout="${LOCK_LIMIT}s" --format=custom -U "$1" -d "$2""#;

/// Reads every row, and throws the result away.
const CHECK: &str =
    r#"exec pg_dump --lock-wait-timeout="${LOCK_LIMIT}s" -U "$1" -d "$2" > /dev/null"#;

const LEFT_OUT: &str = r#"
set -e
psql -XqAt -U "$1" -d "$2" -v ON_ERROR_STOP=1 <<'SQL'
SELECT 'the database ' || quote_ident(datname) FROM pg_database
    WHERE NOT datistemplate AND datname NOT IN ('postgres', 'podnest_restore', current_database());
SELECT 'the user ' || quote_ident(rolname) FROM pg_roles
    WHERE rolname !~ '^pg_' AND rolname <> current_user;
SELECT 'settings from ALTER DATABASE or ALTER ROLE' FROM pg_db_role_setting LIMIT 1;
SELECT 'settings from ALTER SYSTEM' FROM pg_file_settings
    WHERE sourcefile LIKE '%/postgresql.auto.conf' LIMIT 1;
SQL
[ "$2" = postgres ] || psql -XqAt -U "$1" -d postgres -v ON_ERROR_STOP=1 <<'SQL'
SELECT 'tables in the database postgres' FROM pg_class
    WHERE relkind IN ('r', 'p') AND relnamespace NOT IN (SELECT oid FROM pg_namespace
        WHERE nspname ~ '^pg_' OR nspname = 'information_schema') LIMIT 1;
SQL
"#;

/// Without what changes by itself: comments name the version, and `\restrict` holds a random word.
const STRUCTURE: &str = r#"
set -e
all=$(pg_dump --lock-wait-timeout="${LOCK_LIMIT}s" --schema-only -U "$1" -d "$2")
printf '%s\n' "$all" | sed -e '/^--/d' -e '/^\\restrict /d' -e '/^\\unrestrict /d'
"#;

/// Runs as root before the image's own start, which then changes to the user `postgres`. The files
/// are not in the volume, so they are never copied with the data. The folder stays with root: an app
/// can run programs as `postgres`, and could otherwise put a link there that root writes through.
///
/// The rules say who may connect, and the first one that fits counts. They are those of the image,
/// but without TLS they only let in apps of the same environment, which share a network with the
/// database. Docker's gateway is in that network too, and some connections from outside seem to
/// come from there.
const START_WITH_TLS: &str = r#"
set -e
folder=/etc/podnest-tls
mkdir -p "$folder"
(
    umask 077
    printf '%s\n' "$PODNEST_TLS_CERT" > "$folder/cert.pem"
    printf '%s\n' "$PODNEST_TLS_KEY" > "$folder/key.pem"
)
chown postgres "$folder/cert.pem" "$folder/key.pem"
unset PODNEST_TLS_CERT PODNEST_TLS_KEY
{
    echo 'local all all trust'
    echo 'host all all 127.0.0.1/32 trust'
    echo 'host all all ::1/128 trust'
    echo 'hostssl all all all scram-sha-256'
    # Linux writes the address as a number, with its bytes from right to left.
    while read -r _ to gateway _; do
        if [ "$to" = 00000000 ] && [ "$gateway" != 00000000 ]; then
            rest=${gateway#??} && d=${gateway%"$rest"} && gateway=$rest
            rest=${gateway#??} && c=${gateway%"$rest"} && gateway=$rest
            rest=${gateway#??} && b=${gateway%"$rest"} && a=$rest
            echo "hostnossl all all $((0x$a)).$((0x$b)).$((0x$c)).$((0x$d))/32 reject"
        fi
    done < /proc/net/route
    # The networks have no IPv6. If they get it one day, its gateway is not known here.
    echo 'hostnossl all all ::/0 reject'
    echo 'hostnossl all all samenet scram-sha-256'
} > "$folder/pg_hba.conf"
exec docker-entrypoint.sh postgres -c ssl=on \
    -c ssl_cert_file="$folder/cert.pem" -c ssl_key_file="$folder/key.pem" \
    -c hba_file="$folder/pg_hba.conf" "$@"
"#;

/// Docker gives 64 MB, which large queries and the indexes of pgvector do not fit into. It uses memory
/// only when it is needed, and counts in the limit of the container.
fn shared_bytes(memory_mb: u64) -> u64 {
    (memory_mb / 4).max(64) * 1024 * 1024
}

impl Postgres {
    fn script(script: &str, name: &str, db: &DbSpec) -> ContainerCommand {
        ContainerCommand::new(["sh", "-c", script, name, &db.username, &db.database])
            .env("LOCK_LIMIT", LOCK_LIMIT)
    }
}

/// The number that a text begins with.
fn number(text: &str) -> Option<u32> {
    let digits = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    text[..digits].parse().ok()
}

/// What images with extensions have in their tags, such as `pg17` and `0.8.1-pg18`.
fn number_after_pg(tag: &str) -> Option<u32> {
    tag.split(['-', '_', '.']).find_map(|part| number(part.strip_prefix("pg")?))
}

/// Since version 18, the image keeps the data of each version in its own folder below this one.
fn data_folder(version: &str) -> &'static str {
    match number_after_pg(version).or_else(|| number(version)) {
        Some(major) if major < 18 => "/var/lib/postgresql/data",
        _ => "/var/lib/postgresql",
    }
}

impl DatabaseEngine for Postgres {
    fn versions(&self) -> &'static [&'static str] {
        &["18", "19", "17", "16", "15"]
    }

    fn port(&self) -> u16 {
        5432
    }

    fn supports_tls(&self) -> bool {
        true
    }

    fn refuses_plain(&self) -> bool {
        true
    }

    fn rules(&self) -> Option<Rules> {
        Some(Rules {
            kept: &[
                "port",
                "listen_addresses",
                "unix_socket_*",
                "data_directory",
                "config_file",
                "hba_file",
                "ident_file",
                "external_pid_file",
                "ssl",
                "ssl_cert_file",
                "ssl_key_file",
                "ssl_ca_file",
                "ssl_crl_*",
                // With `md5`, nobody could sign in any more after a new password.
                "password_encryption",
                // The usual log, which Podnest shows, would be empty.
                "logging_collector",
            ],
            takes_short_names: false,
            whole: &[],
            fronts: &[],
        })
    }

    fn container(&self, db: &DbSpec) -> Result<ContainerSpec> {
        let mut env = BTreeMap::from([
            ("POSTGRES_USER".into(), Secret::from(&*db.username)),
            ("POSTGRES_PASSWORD".into(), db.password.clone()),
            ("POSTGRES_DB".into(), Secret::from(&*db.database)),
        ]);
        let mut command: Vec<String> = match &db.tls {
            Some(tls) => {
                env.insert("PODNEST_TLS_CERT".into(), Secret::from(&*tls.cert));
                env.insert("PODNEST_TLS_KEY".into(), tls.key.clone());
                ["sh", "-c", START_WITH_TLS, "start"].map(String::from).into()
            }
            None if db.options.is_empty() => Vec::new(),
            None => vec!["postgres".into()],
        };
        for (name, value) in &db.options {
            command.extend(["-c".into(), format!("{name}={value}")]);
        }
        Ok(ContainerSpec {
            name: db.name.clone(),
            image: format!("postgres:{}", db.version),
            env,
            command: (!command.is_empty()).then_some(command),
            environment_id: db.environment_id.clone(),
            mounts: vec![Mount {
                source: db.volume.clone(),
                target: data_folder(&db.version).into(),
                read_only: false,
            }],
            memory_mb: db.memory_mb,
            cpu_milli: db.cpu_milli,
            restart: true,
            extras: Extras { shm_bytes: Some(shared_bytes(db.memory_mb)), ..Default::default() },
            ..Default::default()
        })
    }

    fn says_data(&self) -> Option<[&'static str; 2]> {
        Some(["PGDATA", "PG_MAJOR"])
    }

    fn version_in(&self, image: &str) -> Option<String> {
        let image = image.split('@').next()?;
        let (folder, tag) = image.rsplit_once(':').filter(|(_, tag)| !tag.contains('/'))?;
        let name = folder.rsplit('/').next()?;
        // In other images, a number can be the version of anything.
        let plain = || number(tag).filter(|_| name.contains("postg"));
        number_after_pg(tag).or_else(plain).map(|major| major.to_string())
    }

    fn ready(&self, db: &DbSpec) -> ContainerCommand {
        // While the image sets itself up, it answers on its socket only, so this asks over TCP.
        ContainerCommand::new([
            "pg_isready",
            "-q",
            "-h",
            "127.0.0.1",
            "-U",
            &db.username,
            "-d",
            &db.database,
        ])
    }

    fn dump(&self, db: &DbSpec) -> ContainerCommand {
        Self::script(DUMP, "dump", db)
    }

    fn restore(&self, db: &DbSpec) -> ContainerCommand {
        Self::script(RESTORE, "restore", db)
    }

    fn import(&self, db: &DbSpec) -> ContainerCommand {
        ContainerCommand::new(["sh", "-c", IMPORT, "import", IMPORT, &db.username, &db.database])
    }

    fn check(&self, db: &DbSpec) -> ContainerCommand {
        Self::script(CHECK, "check", db)
    }

    fn structure(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(Self::script(STRUCTURE, "structure", db))
    }

    fn left_out(&self, db: &DbSpec) -> Option<ContainerCommand> {
        Some(Self::script(LEFT_OUT, "left-out", db))
    }

    fn set_password(&self, db: &DbSpec, new: &Secret) -> ContainerCommand {
        let sql = format!(
            "ALTER ROLE \"{}\" PASSWORD '{}'",
            db.username.replace('"', "\"\""),
            new.expose().replace('\'', "''")
        );
        Self::script(SET_PASSWORD, "password", db).env("PODNEST_SQL", sql)
    }

    fn url(&self, db: &DbSpec) -> Secret {
        let mut url = Url::parse("postgres://localhost").expect("this address is right");
        url.set_host(Some(&db.name)).expect("a container's name is a host name");
        url.set_port(Some(self.port())).expect("this address can have a port");
        set_login(&mut url, &db.username, &db.password).expect("this address can have a password");
        url.path_segments_mut().expect("this address can have a path").push(&db.database);
        Secret::from(String::from(url))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        process::{Command, Output},
        thread::sleep,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::databases::{Tls, sample, soon};

    #[test]
    fn the_data_is_kept_where_each_version_puts_it() {
        for (version, target) in [
            ("17", "/var/lib/postgresql/data"),
            ("17.5-alpine", "/var/lib/postgresql/data"),
            ("18", "/var/lib/postgresql"),
            ("19-alpine", "/var/lib/postgresql"),
            ("latest", "/var/lib/postgresql"),
            ("pg17", "/var/lib/postgresql/data"),
            ("latest-pg17", "/var/lib/postgresql/data"),
            ("0.8.1-pg18", "/var/lib/postgresql"),
        ] {
            let spec = Postgres.container(&sample(version)).unwrap();
            assert_eq!(spec.image, format!("postgres:{version}"));
            assert_eq!(spec.mounts[0].source, "vol_1");
            assert_eq!(spec.mounts[0].target, target, "{version}");
        }
    }

    #[test]
    fn the_name_of_an_image_tells_its_version() {
        for (image, version) in [
            ("pgvector/pgvector:pg17", Some("17")),
            ("pgvector/pgvector:0.8.1-pg18-trixie", Some("18")),
            ("timescale/timescaledb:latest-pg16", Some("16")),
            ("postgis/postgis:17-3.5", Some("17")),
            ("h.example.com:5000/my-postgres:15@sha256:ab", Some("15")),
            ("pgvector/pgvector:0.8.1", None),
            ("me/shop-db:12", None),
            ("h.example.com:5000/postgres", None),
            ("postgres", None),
        ] {
            assert_eq!(Postgres.version_in(image).as_deref(), version, "{image}");
        }
    }

    #[test]
    fn the_address_keeps_odd_characters() {
        assert_eq!(
            Postgres.url(&sample("17")).expose(),
            "postgres://shop:p%2541s%27s%22%24w%2F%40%3A%23%3F@shop-db:5432/shop"
        );
    }

    /// A real PostgreSQL, removed at the end.
    struct Container(String);

    impl Container {
        fn start(db: &DbSpec) -> Self {
            let image = Postgres.container(db).unwrap().image;
            Self::start_image(db, &image)
        }

        fn start_image(db: &DbSpec, image: &str) -> Self {
            let spec = Postgres.container(db).unwrap();
            let mut docker = Command::new("docker");
            docker.args(["run", "-d", "--rm", "--tmpfs", &spec.mounts[0].target]);
            for (name, value) in &spec.env {
                docker.arg("-e").arg(format!("{name}={}", value.expose()));
            }
            let out = docker.arg(image).args(spec.command.iter().flatten()).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let container = Self(String::from_utf8(out.stdout).unwrap().trim().to_owned());
            container.wait(db);
            container
        }

        fn wait(&self, db: &DbSpec) {
            for _ in 0..120 {
                if self.run(&Postgres.ready(db), b"").status.success() {
                    return;
                }
                sleep(Duration::from_millis(250));
            }
            panic!("PostgreSQL did not start");
        }

        fn run(&self, command: &ContainerCommand, input: &[u8]) -> Output {
            crate::databases::exec(&self.0, command, input)
        }

        fn ok(&self, command: &ContainerCommand, input: &[u8]) -> Vec<u8> {
            let out = self.run(command, input);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            out.stdout
        }

        /// Asks over the network with a password, as an app does.
        fn query(&self, db: &DbSpec, password: &str, sql: &str) -> Result<String, String> {
            let out = Command::new("docker")
                .args(["exec", "-e", &format!("PGPASSWORD={password}"), &self.0, "sh", "-c"])
                .arg(r#"psql -XAt -v ON_ERROR_STOP=1 -h "$(hostname -i)" -U "$1" -d "$2" -c "$3""#)
                .args(["query", &db.username, &db.database, sql])
                .output()
                .unwrap();
            let text = |bytes| String::from_utf8_lossy(bytes).trim().to_owned();
            if out.status.success() { Ok(text(&out.stdout)) } else { Err(text(&out.stderr)) }
        }
    }

    impl Drop for Container {
        fn drop(&mut self) {
            Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
        }
    }

    /// The engines have no web address to stand in for, so this runs a real one.
    #[test]
    fn postgres_works() {
        let db = DbSpec {
            username: "sh-op".into(),
            database: "my-\"shop".into(),
            ..sample("17-alpine")
        };
        let password = db.password.expose();
        let container = Container::start(&db);
        let query = |sql: &str| container.query(&db, password, sql).unwrap();

        query("CREATE TABLE orders (id int); INSERT INTO orders VALUES (1), (2)");
        let copy = container.ok(&Postgres.dump(&db), b"");
        query("INSERT INTO orders VALUES (3); CREATE TABLE newer (id int)");

        // A damaged copy changes nothing.
        let damaged = container.run(&Postgres.restore(&db), &copy[..copy.len() / 2]);
        assert!(!damaged.status.success());
        assert_eq!(query("SELECT count(*) FROM orders"), "3");

        // A good one brings back exactly what it holds, also right after a failed one.
        container.ok(&Postgres.restore(&db), &copy);
        assert_eq!(query("SELECT count(*) FROM orders"), "2");
        assert_eq!(query("SELECT to_regclass('newer') IS NULL"), "t");
        container.ok(&Postgres.check(&db), b"");

        let structure = || container.ok(&Postgres.structure(&db).unwrap(), b"");
        let before = structure();
        assert!(String::from_utf8_lossy(&before).contains("CREATE TABLE public.orders"));
        query("INSERT INTO orders VALUES (4)");
        assert_eq!(structure(), before, "only the data changed");
        query("ALTER TABLE orders ADD COLUMN note text");
        assert_ne!(structure(), before);

        let new = "n'e\"w\\ $1";
        container.ok(&Postgres.set_password(&db, &Secret::from(new)), b"");
        assert!(container.query(&db, password, "SELECT 1").is_err());
        assert_eq!(container.query(&db, new, "SELECT 1").unwrap(), "1");
    }

    /// Readers of an app's tables, such as Grafana, with every way in which a copy can name them.
    #[test]
    fn a_copy_with_other_users_fits_everywhere() {
        for version in ["17-alpine", "18"] {
            let db = sample(version);
            let password = db.password.expose();
            let one = Container::start(&db);
            let query = |sql: &str| one.query(&db, password, sql).unwrap();
            query(
                r#"CREATE ROLE readonly LOGIN PASSWORD 'r'; CREATE ROLE "odd ""name; --" LOGIN;
                CREATE TABLE m (id int, owner text);
                INSERT INTO m SELECT n, md5(n::text) || md5((-n)::text)
                    FROM generate_series(1, 60000) n;
                INSERT INTO m VALUES (0, 'readonly');
                GRANT SELECT ON m TO readonly WITH GRANT OPTION;
                SET SESSION AUTHORIZATION readonly;
                GRANT SELECT ON m TO "odd ""name; --"; RESET SESSION AUTHORIZATION;
                ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO readonly;
                ALTER TABLE m ENABLE ROW LEVEL SECURITY;
                CREATE POLICY own ON m TO readonly, "odd ""name; --" USING (owner = current_user);
                COMMENT ON POLICY own ON m IS 'only their own';
                CREATE FUNCTION no() RETURNS event_trigger LANGUAGE plpgsql
                    AS $$ BEGIN RAISE 'no changes'; END $$;
                CREATE EVENT TRIGGER no_rights ON ddl_command_start WHEN TAG IN ('GRANT')
                    EXECUTE FUNCTION no()"#,
            );
            let copy = one.ok(&Postgres.dump(&db), b"");
            assert!(copy.len() > 2 * 1024 * 1024, "more than is read at first: {}", copy.len());

            // On the same server, they can read as before.
            one.ok(&Postgres.restore(&db), &copy);
            let readonly = DbSpec { username: "readonly".into(), ..db.clone() };
            let count = "SELECT count(*) FROM m";
            assert_eq!(one.query(&readonly, "r", count).unwrap(), "1", "{version}");

            // A new one has all data, and the users without a login.
            let two = Container::start(&db);
            two.ok(&Postgres.restore(&db), &copy);
            two.ok(&Postgres.check(&db), b"");
            let there = |sql: &str| two.query(&db, password, sql).unwrap();
            assert_eq!(there(count), "60001", "{version}");
            let roles = "SELECT count(*) FROM pg_roles WHERE NOT rolcanlogin AND rolname !~ '^pg_'";
            assert_eq!(there(roles), "2");
            assert_eq!(there("SET ROLE readonly; SELECT count(*) FROM m"), "SET\n1");
            assert_eq!(there("SELECT count(*) FROM pg_event_trigger"), "1");
            assert_eq!(there("SELECT count(*) FROM pg_default_acl"), "1");
            assert!(two.query(&readonly, "r", count).is_err());
            let structure =
                |container: &Container| container.ok(&Postgres.structure(&db).unwrap(), b"");
            assert_eq!(structure(&one), structure(&two), "{version}");

            // Nothing stays behind, and a damaged copy changes nothing.
            let damaged = two.run(&Postgres.restore(&db), &copy[..copy.len() / 2]);
            assert!(!damaged.status.success());
            assert_eq!(there(count), "60001");
            let left = ContainerCommand::new(["sh", "-c", "ls /tmp"]);
            assert_eq!(two.ok(&left, b""), b"");
            assert_eq!(there("SELECT count(*) FROM pg_database WHERE datname ~ 'restore'"), "0");
        }
    }

    #[test]
    fn a_restore_keeps_what_was_set_for_the_database() {
        for version in ["15-alpine", "18"] {
            let db = DbSpec { database: "my-shop".into(), ..sample(version) };
            let password = db.password.expose();
            let container = Container::start(&db);
            let query = |sql: &str| container.query(&db, password, sql).unwrap();
            query(
                r#"CREATE ROLE reader LOGIN PASSWORD 'r'; CREATE ROLE stranger LOGIN PASSWORD 's';
                CREATE SCHEMA "my app"; CREATE TABLE "my app".orders (id int);
                ALTER DATABASE "my-shop" SET timezone = 'Asia/Kolkata';
                ALTER DATABASE "my-shop" SET search_path = "my app", "$user", public;
                ALTER DATABASE "my-shop" SET "app.Key" = 'it''s, "this"';
                ALTER ROLE reader IN DATABASE "my-shop" SET work_mem = '7MB';
                ALTER DATABASE "my-shop" CONNECTION LIMIT 33;
                REVOKE ALL ON DATABASE "my-shop" FROM PUBLIC;
                GRANT CONNECT ON DATABASE "my-shop" TO reader WITH GRANT OPTION"#,
            );
            let all = r#"SELECT (SELECT json_agg(json_build_array(setrole, setconfig) ORDER BY setrole)
                    FROM pg_db_role_setting s WHERE s.setdatabase = d.oid),
                datconnlimit, has_database_privilege('reader', datname, 'CONNECT WITH GRANT OPTION'),
                has_database_privilege('reader', datname, 'TEMPORARY'),
                has_database_privilege('stranger', datname, 'CONNECT')
                FROM pg_database d WHERE datname = current_database()"#;
            let before = query(all);
            assert!(before.ends_with("|33|t|f|f"), "{before}");
            let copy = container.ok(&Postgres.dump(&db), b"");
            container.ok(&Postgres.restore(&db), &copy);
            assert_eq!(query(all), before, "{version}");
            assert_eq!(query("SHOW timezone"), "Asia/Kolkata");
            assert_eq!(query("SELECT count(*) FROM orders"), "0");
            let reader = DbSpec { username: "reader".into(), ..db.clone() };
            assert_eq!(container.query(&reader, "r", "SHOW work_mem").unwrap(), "7MB");
            let stranger = DbSpec { username: "stranger".into(), ..db.clone() };
            assert!(container.query(&stranger, "s", "SELECT 1").is_err());

            // What was set since then counts more than what the copy holds.
            query(r#"ALTER DATABASE "my-shop" SET timezone = 'Asia/Tokyo'"#);
            let newer = query(all);
            container.ok(&Postgres.restore(&db), &copy);
            assert_eq!(query(all), newer, "{version}");

            // As long as nobody took it away, everybody may connect.
            query(r#"GRANT CONNECT ON DATABASE "my-shop" TO PUBLIC"#);
            container.ok(&Postgres.restore(&db), &copy);
            assert_eq!(container.query(&stranger, "s", "SELECT 1").unwrap(), "1");
            let usual = DbSpec { database: "usual".into(), ..db.clone() };
            query("CREATE DATABASE usual");
            container.ok(&Postgres.restore(&usual), &copy);
            let usual = DbSpec { username: "stranger".into(), ..usual };
            assert_eq!(container.query(&usual, "s", "SELECT 1").unwrap(), "1");
        }
    }

    /// The images behind "Extras" in the dashboard, in dashboard/src/areas/databases/extras.ts.
    #[test]
    fn what_extras_save_comes_back() {
        for (version, image, name, make, ask) in [
            (
                "18",
                "pgvector/pgvector:pg18",
                "vector",
                "CREATE TABLE t (id int, v vector(2)); CREATE INDEX ON t USING hnsw (v vector_l2_ops);
                 INSERT INTO t VALUES (1, '[1,1]'), (2, '[9,9]')",
                "SELECT id FROM t ORDER BY v <-> '[8,8]' LIMIT 1",
            ),
            (
                "17",
                "postgis/postgis:17-3.6",
                "postgis",
                "CREATE TABLE t (id int, v geometry(Point)); CREATE INDEX ON t USING gist (v);
                 INSERT INTO t VALUES (1, 'POINT(1 1)'), (2, 'POINT(9 9)')",
                "SELECT id FROM t ORDER BY v <-> 'POINT(8 8)'::geometry LIMIT 1",
            ),
        ] {
            let db = sample(version);
            let real = Container::start_image(&db, image);
            let query = |on: &Container, sql: &str| on.query(&db, db.password.expose(), sql);
            query(&real, &format!("CREATE EXTENSION IF NOT EXISTS {name}; {make}")).unwrap();
            let copy = real.ok(&Postgres.dump(&db), b"");
            query(&real, "DELETE FROM t WHERE id = 2").unwrap();
            real.ok(&Postgres.restore(&db), &copy);
            assert_eq!(query(&real, ask).unwrap(), "2", "{image}");
            // As in the check of a backup.
            let empty = Container::start_image(&db, image);
            empty.ok(&Postgres.restore(&db), &copy);
            empty.ok(&Postgres.check(&db), b"");
            assert_eq!(query(&empty, ask).unwrap(), "2", "{image}");
        }
    }

    /// What was set for a database and its users, and how many may connect.
    const SETTINGS: &str = r#"SELECT (SELECT json_agg(json_build_array(
            CASE setrole WHEN 0 THEN '' ELSE pg_get_userbyid(setrole) END, line) ORDER BY setrole, line)
            FROM pg_db_role_setting s, unnest(setconfig) line WHERE s.setdatabase = d.oid),
        datconnlimit, datistemplate, shobj_description(oid, 'pg_database')
        FROM pg_database d WHERE datname = current_database()"#;

    /// They are in every copy, but `pg_restore` leaves them out.
    #[test]
    fn a_new_database_gets_the_settings_of_the_old_one() {
        for (image, version) in
            [("postgres:15-alpine", "15"), ("postgres:18", "18"), ("postgis/postgis:17-3.5", "17")]
        {
            let old = DbSpec { database: "old \"shop".into(), ..sample(version) };
            let password = old.password.expose();
            let one = Container::start_image(&old, image);
            one.query(
                &old,
                password,
                r#"CREATE ROLE "the reader"; CREATE SCHEMA "my app";
                CREATE TABLE "my app".orders (id int);
                ALTER DATABASE "old ""shop" SET search_path = "my app", "$user", public;
                ALTER DATABASE "old ""shop" SET "app.Key" = 'it''s, "this" \ "old ""shop"

ALTER DATABASE "old ""shop" is a word here; ';
                ALTER ROLE "the reader" IN DATABASE "old ""shop" SET work_mem = '7MB';
                ALTER DATABASE "old ""shop" SET default_transaction_read_only = on;
                ALTER DATABASE "old ""shop" CONNECTION LIMIT 33;"#,
            )
            .unwrap();
            let before = one.query(&old, password, SETTINGS).unwrap();
            assert!(before.contains("the reader") && before.ends_with("|33|f|"), "{before}");
            let copy = one.ok(&Postgres.dump(&old), b"");

            for name in ["new-shop", "old \"shop"] {
                let new = DbSpec { database: name.into(), ..old.clone() };
                let two = Container::start_image(&new, image);
                let query = |sql: &str| two.query(&new, password, sql).unwrap();
                two.ok(&Postgres.restore(&new), &copy);
                assert_eq!(query(SETTINGS), before, "{image} {name}");
                assert_eq!(query("SELECT count(*) FROM orders"), "0");
                let others = format!(
                    "SELECT count(*) FROM pg_database WHERE datname ~ 'shop|restore' AND datname <> '{name}'"
                );
                assert_eq!(query(&others), "0");
                let login = "SELECT rolcanlogin FROM pg_roles WHERE rolname = 'the reader'";
                assert_eq!(query(login), "f");
            }
        }
    }

    #[test]
    fn settings_never_keep_a_new_database_closed() {
        let old = DbSpec { database: "old".into(), ..sample("18") };
        let password = old.password.expose();
        let one = Container::start(&old);
        one.query(
            &old,
            password,
            "CREATE TABLE orders (id int);
            ALTER DATABASE old SET session_preload_libraries = 'not_there';
            ALTER DATABASE old IS_TEMPLATE true",
        )
        .unwrap();
        let options = r#"PGOPTIONS="-c session_preload_libraries=" exec pg_dump -Fc -U "$1" "$2""#;
        let dump = ContainerCommand::new(["sh", "-c", options, "sh", &old.username, &old.database]);
        let copy = one.ok(&dump, b"");

        for name in ["new", "old"] {
            let new = DbSpec { database: name.into(), ..old.clone() };
            let two = Container::start(&new);
            // Twice, because nobody can delete a template.
            for _ in 0..2 {
                two.ok(&Postgres.restore(&new), &copy);
                let query = |sql: &str| two.query(&new, password, sql).unwrap();
                assert_eq!(query("SELECT count(*) FROM orders"), "0");
                assert_eq!(query(SETTINGS), "|-1|f|", "{name}");
            }
        }
    }

    #[test]
    fn an_app_with_the_old_name_does_not_stop_a_restore() {
        let old = DbSpec { database: "old".into(), ..sample("18") };
        let password = old.password.expose();
        let one = Container::start(&old);
        one.query(
            &old,
            password,
            "CREATE TABLE orders (id int); ALTER DATABASE old SET work_mem = '7MB'",
        )
        .unwrap();
        let copy = one.ok(&Postgres.dump(&old), b"");
        let new = DbSpec { database: "new".into(), ..old.clone() };
        let two = Container::start(&new);
        // Each stays connected once it gets in.
        let app = r#"for _ in 1 2 3 4 5 6; do
            while [ ! -e /tmp/end ]; do
                psql -qU "$1" -d old -c "\! touch /tmp/was_in" -c "SELECT pg_sleep(60)" || true
            done &
        done; wait"#;
        let app = ContainerCommand::new(["sh", "-c", app, "app", &old.username]);
        std::thread::scope(|scope| {
            scope.spawn(|| two.run(&app, b""));
            let end = ContainerCommand::new(["touch", "/tmp/end"]);
            let restored: Vec<_> =
                (0..3).map(|_| two.run(&Postgres.restore(&new), &copy)).collect();
            two.ok(&end, b"");
            for out in restored {
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            }
        });
        two.ok(&ContainerCommand::new(["test", "-e", "/tmp/was_in"]), b"");
        assert_eq!(two.query(&new, password, "SHOW work_mem").unwrap(), "7MB");
        assert_eq!(two.query(&new, password, SETTINGS).unwrap(), r#"[["", "work_mem=7MB"]]|-1|f|"#);
    }

    #[test]
    fn a_restore_that_was_cut_off_leaves_nothing_for_long() {
        let db = sample("18");
        let password = db.password.expose();
        let container = Container::start(&db);
        let query = |sql: &str| container.query(&db, password, sql).unwrap();
        query("CREATE TABLE orders (id int)");
        let copy = container.ok(&Postgres.dump(&db), b"");
        query("CREATE DATABASE left_over");
        query(
            "COMMENT ON DATABASE left_over IS 'An unfinished restore of Podnest. It can be deleted.'",
        );
        query("CREATE DATABASE other");
        container.ok(&Postgres.restore(&db), &copy);
        let names = "SELECT string_agg(datname, ',' ORDER BY datname) FROM pg_database
            WHERE NOT datistemplate AND datname <> 'postgres'";
        assert_eq!(query(names), format!("other,{}", db.database));
    }

    /// These images make extensions in each new database, and some only come back with the usual
    /// search_path.
    #[test]
    fn extensions_of_other_images_come_back() {
        for (version, image, name) in [
            ("14", "postgis/postgis:14-3.5", "postgis_tiger_geocoder"),
            ("17", "postgis/postgis:17-3.5", "postgis_tiger_geocoder"),
            ("14", "pgvector/pgvector:pg14", "vector"),
            ("18", "pgvector/pgvector:pg18", "vector"),
        ] {
            let db = sample(version);
            let real = Container::start_image(&db, image);
            let query = |on: &Container, sql: &str| on.query(&db, db.password.expose(), sql);
            let own = format!(
                "CREATE EXTENSION IF NOT EXISTS {name}; CREATE SCHEMA own;
                CREATE EXTENSION hstore WITH SCHEMA own; CREATE TABLE own.t (id int, h own.hstore);
                INSERT INTO own.t VALUES (1, 'a=>1'), (2, 'b=>2')"
            );
            query(&real, &own).unwrap();
            let all =
                "SELECT string_agg(e.extname || ' in ' || n.nspname, ', ' ORDER BY e.extname) FROM pg_extension e
                JOIN pg_namespace n ON n.oid = e.extnamespace";
            let before = query(&real, all).unwrap();
            assert!(before.contains(name), "{image}: {before}");
            let copy = real.ok(&Postgres.dump(&db), b"");
            query(&real, "DELETE FROM own.t WHERE id = 2").unwrap();
            // A new one is as when a backup is checked.
            for on in [&real, &Container::start_image(&db, image)] {
                on.ok(&Postgres.restore(&db), &copy);
                on.ok(&Postgres.check(&db), b"");
                assert_eq!(query(on, all).unwrap(), before, "{image}");
                let asked = "SELECT h OPERATOR(own.->) 'b' FROM own.t WHERE id = 2";
                assert_eq!(query(on, asked).unwrap(), "2", "{image}");
            }
        }
    }

    /// What the tools of PostgreSQL write, from a server with other users and another database.
    #[test]
    fn postgres_reads_files_from_elsewhere() {
        for version in ["17-alpine", "18"] {
            reads_files_from_elsewhere(version);
        }
    }

    fn reads_files_from_elsewhere(version: &str) {
        let there =
            DbSpec { username: "boss".into(), database: "old shop".into(), ..sample(version) };
        let from = Container::start(&there);
        let sh = |script: &str| {
            from.ok(&ContainerCommand::new(["sh", "-ec", script, "sh", &there.database]), b"")
        };
        sh(r#"psql -Xq -v ON_ERROR_STOP=1 -U boss -d "$1" -c "
            CREATE ROLE seller; CREATE ROLE reader;
            CREATE TABLE orders (id serial PRIMARY KEY, note text);
            INSERT INTO orders (note) VALUES ('a'), (E'two\nlines; GRANT ALL');
            CREATE FUNCTION two() RETURNS int LANGUAGE sql RETURN 2;
            CREATE VIEW ids AS SELECT id, two() FROM orders;
            ALTER TABLE orders OWNER TO seller;
            GRANT SELECT ON orders TO reader;
            ALTER DEFAULT PRIVILEGES GRANT SELECT ON TABLES TO reader""#);

        let here = sample(version);
        // Each file goes into a new database, as it does for real.
        let load = |file: &[u8]| {
            let container = Container::start(&here);
            let out = container.run(&Postgres.import(&here), file);
            (container, out)
        };
        for dump in [
            r#"pg_dump -U boss "$1""#,
            r#"pg_dump -U boss --clean "$1""#,
            r#"pg_dump -U boss --clean --if-exists --create --inserts "$1""#,
            r#"pg_dump -U boss -Fc "$1""#,
            r#"pg_dump -U boss -Ft "$1""#,
            "pg_dumpall -U boss --clean",
        ] {
            let (container, out) = load(&sh(dump));
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{version}, {dump}: {error}");
            let query = |sql| container.query(&here, here.password.expose(), sql).unwrap();
            assert_eq!(query("SELECT count(*) FROM ids"), "2", "{dump}");
            assert_eq!(query("SELECT note FROM orders WHERE id = 2"), "two\nlines; GRANT ALL");
            // What Podnest makes of it fits into a database that has none of these users.
            let copy = container.ok(&Postgres.dump(&here), b"");
            let real = Container::start(&here);
            real.ok(&Postgres.restore(&here), &copy);
            let count = real.query(&here, here.password.expose(), "SELECT count(*) FROM ids");
            assert_eq!(count.unwrap(), "2", "{dump}");
        }

        let plain = sh(r#"pg_dump -U boss "$1""#);
        let archive = sh(r#"pg_dump -U boss -Fc "$1""#);
        let rules = [&plain[..], b"CREATE POLICY own ON public.orders TO seller USING (true);"];
        let two = b"CREATE TABLE a (); CREATE DATABASE b; \n\\connect b\nCREATE TABLE a ();";
        for (file, reason) in [
            (&plain[..plain.len() / 2], "not complete"),
            (&archive[..archive.len() / 2], "end of file"),
            (&rules.concat(), "\"seller\" does not exist"),
            (&two[..], "several databases: b, shop"),
            (b"CREATE TABLE a (); INSERT INTO missing VALUES (1);", "\"missing\" does not exist"),
            (b"CREATE TABLE a (); COPY a FROM stdin;\n1\t2\n\\.\n", "extra data"),
            (b"", "no tables"),
            (b"\x89PNG\r\n\x1a\n\0\0", "invalid byte sequence"),
        ] {
            let (_container, out) = load(file);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{reason}");
            assert!(error.contains(reason), "{reason}: {error}");
            assert!(!error.contains(here.password.expose()));
        }

        // A file can name programs, which then have no more rights than the database itself.
        let (container, _) = load(b"CREATE TABLE a ();\n\\! id -u > /tmp/who\n");
        let who = container.ok(&ContainerCommand::new(["cat", "/tmp/who"]), b"");
        assert_ne!(who, b"0\n");
    }

    #[test]
    fn postgres_explains_a_failure() {
        let db = sample("17-alpine");
        let container = Container::start(&db);
        let missing = DbSpec { database: "missing".into(), ..db };
        for command in [Postgres.dump(&missing), Postgres.check(&missing)] {
            let out = container.run(&command, b"");
            assert!(!out.status.success());
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(text.contains("missing"), "{text}");
            assert!(!text.contains(missing.password.expose()));
        }
    }

    #[test]
    fn postgres_does_not_wait_forever_for_a_locked_table() {
        let db = sample("17-alpine");
        let container = Container::start(&db);
        container.query(&db, db.password.expose(), "CREATE TABLE orders (id int)").unwrap();
        let copy = container.ok(&Postgres.dump(&db), b"");
        let sql = "BEGIN; LOCK TABLE orders; SELECT pg_sleep(60)";
        let app = Command::new("docker")
            .args(["exec", "-d", &container.0, "psql", "-U", &db.username, "-d", &db.database])
            .args(["-c", sql])
            .output();
        assert!(app.unwrap().status.success());
        sleep(Duration::from_secs(1));
        for command in [Postgres.dump(&db), Postgres.check(&db), Postgres.structure(&db).unwrap()] {
            let start = Instant::now();
            let out = container.run(&soon(command), b"");
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && text.contains("timeout"), "{text}");
            assert!(start.elapsed() < Duration::from_secs(20));
        }
        // This ends the app's connections, and so its locks.
        container.ok(&Postgres.restore(&db), &copy);
    }

    #[test]
    fn it_shares_a_quarter_of_its_memory() {
        for (memory_mb, shared_mb) in [(128, 64), (256, 64), (512, 128), (2048, 512)] {
            let spec = Postgres.container(&DbSpec { memory_mb, ..sample("17") }).unwrap();
            assert_eq!(spec.extras.shm_bytes, Some(shared_mb * 1024 * 1024), "{memory_mb}");
        }
    }

    #[test]
    fn a_database_without_tls_starts_as_the_image_does() {
        let spec = Postgres.container(&sample("17")).unwrap();
        assert_eq!(spec.command, None);
        assert!(!spec.env.keys().any(|name| name.contains("TLS")));
    }

    /// A certificate that signs itself, only for this test.
    fn certificate(image: &str) -> Tls {
        let out = Command::new("docker")
            .args(["run", "--rm", "--entrypoint", "sh", image, "-c"])
            .arg(
                "openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=shop-db \\
                 -keyout /tmp/key -out /tmp/cert 2>/dev/null && cat /tmp/cert /tmp/key",
            )
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let text = String::from_utf8(out.stdout).unwrap();
        let (cert, key) = text.split_at(text.rfind("-----BEGIN").unwrap());
        Tls { cert: cert.into(), key: Secret::from(key) }
    }

    #[test]
    fn postgres_answers_with_tls_and_without() {
        for version in ["17-alpine", "17"] {
            let tls = certificate("postgres:17");
            let db = DbSpec { tls: Some(tls.clone()), ..sample(version) };
            let container = Container::start(&db);
            let asks = |mode: &str| {
                let sql = "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
                let out = Command::new("docker")
                    .args(["exec", "-e", &format!("PGSSLMODE={mode}"), "-e"])
                    .arg(format!("PGPASSWORD={}", db.password.expose()))
                    .args([&container.0, "sh", "-c"])
                    .arg(r#"psql -XAt -h "$(hostname -i)" -U shop -d shop -c "$1""#)
                    .args(["query", sql])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
                String::from_utf8(out.stdout).unwrap().trim().to_owned()
            };
            assert_eq!(asks("require"), "t", "{version}");
            assert_eq!(asks("disable"), "f", "{version}");

            // The start script runs again.
            Command::new("docker").args(["restart", "-t", "5", &container.0]).output().unwrap();
            container.wait(&db);
            assert_eq!(asks("require"), "t", "{version}");

            // Only the database's user can read the key, and the database does not keep it around.
            let show = |script: &str| {
                let command = ContainerCommand::new(["sh", "-c", script]);
                String::from_utf8(container.ok(&command, b"")).unwrap().trim().to_owned()
            };
            assert_eq!(show("stat -c '%U %a' /etc/podnest-tls/key.pem"), "postgres 600");
            assert_eq!(show("stat -c '%U %a' /etc/podnest-tls"), "root 755");
            assert_eq!(show("su postgres -c 'grep -c PODNEST_TLS /proc/1/environ || true'"), "0");
        }
    }
}
