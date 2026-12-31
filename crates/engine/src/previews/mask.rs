//! Hides personal data in a copy of a database, before a preview gets it.
//!
//! What nobody thought of must not slip through. So the rule is the other way round: everything that
//! can hold text is hidden, and a person lists the columns that may stay. A kind of column that is
//! not known here is emptied, and if that is not possible, or anything else is unclear, there is no
//! copy at all.
//!
//! The same text always becomes the same other text within one copy, so what belongs together still
//! does. It comes from a hash with a random word that is made inside the database and never leaves
//! it, so nobody can find out the old text by trying. Whoever can write a row into the real database
//! still sees in the next copy which other rows have the same text.

use std::{collections::BTreeMap, fmt::Write};

use podnest_actions::areas::git::fits;
use podnest_core::{ContainerCommand, Error, Result};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use crate::backups::Source;

/// The kinds of databases this works for.
pub const KINDS: [&str; 3] = ["postgres", "mysql", "mariadb"];

/// Where frameworks note which changes of the structure were made. An app would make all of them
/// again without it. They hold names of files, not of people.
const OF_FRAMEWORKS: [&str; 15] = [
    "schema_migrations",
    "ar_internal_metadata",
    "_prisma_migrations",
    "__drizzle_migrations",
    "knex_migrations",
    "sequelizemeta",
    "migrations",
    "typeorm_migrations",
    "django_migrations",
    "alembic_version",
    "doctrine_migration_versions",
    "goose_db_version",
    "gorp_migrations",
    "__efmigrationshistory",
    "atlas_schema_revisions",
];

/// What a table with the usual name `migrations` holds then, in alphabetical order: Laravel, TypeORM,
/// db-migrate, postgres-migrations and CodeIgniter. An app may count birds in one.
const IN_MIGRATIONS: [&[&str]; 5] = [
    &["batch", "id", "migration"],
    &["id", "name", "timestamp"],
    &["id", "name", "run_on"],
    &["executed_at", "hash", "id", "name"],
    &["batch", "class", "group", "id", "namespace", "time", "version"],
];

/// Numbers with such a word in their name can open something, such as a code sent to a phone.
const OPENS: [&str; 12] = [
    "code", "codes", "cvc", "cvv", "otp", "passcode", "password", "pin", "reset", "secret",
    "token", "totp",
];

/// No list of tables or counts is longer. The program that answers may be anything.
const LONGEST_ANSWER: usize = 16 << 20;

/// How much of a hash is used. 60 bits are enough that two texts never become the same.
const SHOWN: usize = 15;
const MAIL: &str = "@example.com";
/// How a new UUID looks. MariaDB refuses those whose fourth part starts with `80`.
const SCRAMBLED: &str = "________-____-8___-a___-____________";

/// One line of the answer to `COLUMNS`. Numbers, because not every kind has a true and a false.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct Column {
    /// Only PostgreSQL has them.
    schema: String,
    table: String,
    name: String,
    kind: String,
    /// The most characters or bytes it can hold.
    length: Option<u64>,
    /// It cannot be empty.
    required: u8,
    /// The database fills it in itself from other columns.
    computed: u8,
    /// The database changes it with every change of the row.
    touched: u8,
    /// A table that is only a list of others, which hold the rows.
    parts: u8,
    is_enum: u8,
    is_list: u8,
}

/// Something about the whole database. Anything here but `triggers` ends it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Note {
    problem: Option<String>,
    triggers: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// Nothing personal, such as a number or a yes.
    Stay,
    Text,
    /// Binary data that can be a key.
    Bytes,
    Json,
    /// Another one. The old one can be the key to something, such as a link for a new password.
    Uuid,
    Zero,
    /// Only the year stays, because it can be a birthday.
    Year,
    /// An empty value that is not NULL.
    Blank,
    Null,
}

/// What differs between the kinds of databases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialect {
    Postgres,
    MySql,
    MariaDb,
}

const POSTGRES_COLUMNS: &str = r"
SELECT json_build_object('problem',
    'It is connected to another database, and the copy would hold the login for that one.')
WHERE EXISTS (SELECT FROM pg_foreign_server) OR EXISTS (SELECT FROM pg_subscription);
SELECT json_build_object('triggers',
    (SELECT count(*) FROM pg_trigger WHERE tgenabled IN ('A', 'R') AND NOT tgisinternal)
    + (SELECT count(*) FROM pg_rewrite WHERE ev_enabled IN ('A', 'R')));
SELECT json_build_object(
    'schema', n.nspname, 'table', c.relname, 'name', a.attname,
    -- A kind of one's own can have the name of a harmless one.
    'kind', CASE WHEN e.typnamespace = 'pg_catalog'::regnamespace OR e.typname = 'citext'
        THEN b.typname ELSE 'own ' || b.typname END,
    'length', CASE WHEN b.typname IN ('varchar', 'bpchar') AND m.typmod > 4 THEN m.typmod - 4 END,
    'required', (a.attnotnull OR t.typnotnull)::int, 'computed', (a.attgenerated <> '')::int,
    'parts', (c.relkind = 'p')::int, 'is_enum', (e.typtype = 'e')::int,
    'is_list', (b.typcategory = 'A')::int)
FROM pg_attribute a
JOIN pg_class c ON c.oid = a.attrelid
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_type t ON t.oid = a.atttypid
CROSS JOIN LATERAL (SELECT CASE WHEN t.typtype = 'd' THEN t.typtypmod ELSE a.atttypmod END) m (typmod)
JOIN pg_type b ON b.oid = CASE WHEN t.typtype = 'd' THEN t.typbasetype ELSE t.oid END
JOIN pg_type e ON e.oid = CASE WHEN b.typcategory = 'A' AND b.typelem <> 0 THEN b.typelem ELSE b.oid END
WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND a.attnum > 0 AND NOT a.attisdropped
    AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\_%'
ORDER BY 1::text;
";

/// `JSON` is only another name for text in MariaDB, with a check that it can be read.
const MYSQL_COLUMNS: &str = r"
SELECT JSON_OBJECT('problem', CONCAT('The table ', TABLE_NAME, ' is of a kind that cannot be hidden: ',
    COALESCE(ENGINE, TABLE_TYPE)))
FROM information_schema.TABLES
WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE NOT IN ('VIEW', 'SEQUENCE')
    AND (TABLE_TYPE <> 'BASE TABLE' OR COALESCE(ENGINE, '') NOT IN ('InnoDB', 'MyISAM', 'Aria', 'MEMORY'));
SELECT JSON_OBJECT('triggers', COUNT(*)) FROM information_schema.TRIGGERS
WHERE TRIGGER_SCHEMA = DATABASE();
SELECT JSON_OBJECT(
    'table', c.TABLE_NAME, 'name', c.COLUMN_NAME, 'kind', {kind},
    'length', IF(c.DATA_TYPE LIKE '%char' OR c.DATA_TYPE LIKE '%binary',
        c.CHARACTER_MAXIMUM_LENGTH, NULL),
    'required', IF(c.IS_NULLABLE = 'NO', 1, 0),
    'computed', IF(COALESCE(c.GENERATION_EXPRESSION, '') <> '', 1, 0),
    'touched', IF(c.EXTRA LIKE '%on update%', 1, 0))
FROM information_schema.COLUMNS c
JOIN information_schema.TABLES t ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME
WHERE c.TABLE_SCHEMA = DATABASE() AND t.TABLE_TYPE = 'BASE TABLE'
ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION;
";

const MARIADB_KIND: &str = r"IF(c.DATA_TYPE = 'longtext' AND EXISTS (
        SELECT 1 FROM information_schema.CHECK_CONSTRAINTS k
        WHERE k.CONSTRAINT_SCHEMA = c.TABLE_SCHEMA AND k.TABLE_NAME = c.TABLE_NAME
            AND k.CHECK_CLAUSE LIKE CONCAT('%json_valid(`', c.COLUMN_NAME, '`)%')
    ), 'json', c.DATA_TYPE)";

impl Dialect {
    fn of(engine: &str) -> Result<Self> {
        match engine {
            "postgres" => Ok(Self::Postgres),
            "mysql" => Ok(Self::MySql),
            "mariadb" => Ok(Self::MariaDb),
            _ => Err(Error::conflict("Podnest cannot hide the data of this kind of database.")),
        }
    }

    fn columns(self) -> String {
        match self {
            Self::Postgres => POSTGRES_COLUMNS.to_owned(),
            Self::MySql => MYSQL_COLUMNS.replace("{kind}", "c.DATA_TYPE"),
            Self::MariaDb => MYSQL_COLUMNS.replace("{kind}", MARIADB_KIND),
        }
    }

    fn how(self, column: &Column) -> How {
        let kind = &*column.kind;
        let or_null = |how| if column.required == 0 { How::Null } else { how };
        if column.is_enum == 1 {
            return How::Stay;
        }
        let number = if opens(&column.name) { or_null(How::Zero) } else { How::Stay };
        if self == Self::Postgres {
            // The name of a list is that of its kind, with `_` in front.
            let one = if column.is_list == 1 { kind.trim_start_matches('_') } else { kind };
            return match one {
                "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" | "money"
                    if column.is_list == 0 || number == How::Stay =>
                {
                    number
                }
                "bool" | "oid" | "timestamp" | "timestamptz" | "time" | "timetz" | "interval" => {
                    How::Stay
                }
                _ if column.is_list == 1 => How::Blank,
                "uuid" => How::Uuid,
                "date" => How::Year,
                "text" | "varchar" | "bpchar" | "citext" => How::Text,
                "json" | "jsonb" => How::Json,
                "bytea" => How::Blank,
                _ => How::Null,
            };
        }
        match kind {
            "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "decimal" | "float"
            | "double" | "bit" => number,
            "enum" | "set" | "datetime" | "timestamp" | "time" | "year" => How::Stay,
            "uuid" => How::Uuid,
            "date" => How::Year,
            "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" => How::Text,
            "json" => How::Json,
            "binary" | "varbinary" => How::Bytes,
            "tinyblob" | "blob" | "mediumblob" | "longblob" => or_null(How::Blank),
            _ => How::Null,
        }
    }

    fn name(self, name: &str) -> String {
        match self {
            Self::Postgres => format!("\"{}\"", name.replace('"', "\"\"")),
            _ => format!("`{}`", name.replace('`', "``")),
        }
    }

    /// The new value of a column, and what is true for it afterwards.
    fn change(self, column: &Column, how: How) -> Option<(String, String)> {
        let name = self.name(&column.name);
        let postgres = self == Self::Postgres;
        let text = if postgres { format!("{name}::text") } else { name.clone() };
        let length = column.length.unwrap_or(u64::MAX);
        let part = |most: usize| {
            usize::try_from(length).map_or(most, |length| most.min(length.saturating_sub(1)))
        };
        // Says what kind of value it is, too.
        let unless_null = |value| format!("CASE WHEN {name} IS NULL THEN {name} ELSE {value} END");
        Some(match how {
            How::Stay => return None,
            How::Null => ("NULL".into(), format!("{name} IS NULL")),
            How::Blank if postgres && column.is_list == 1 => {
                (unless_null("'{}'"), format!("{text} = '{{}}'"))
            }
            How::Blank => (unless_null("''"), format!("{name} = ''")),
            How::Json if postgres => (unless_null("'{}'"), format!("{text} = '{{}}'")),
            // MySQL would make a text in JSON from a plain '{}', and compare it with one.
            How::Json => (unless_null("JSON_OBJECT()"), format!("CAST({name} AS CHAR) = '{{}}'")),
            // In quotes, or it would be no money.
            How::Zero if postgres => (unless_null("'0'"), format!("{name} = '0'")),
            How::Zero => (unless_null("0"), format!("{name} = 0")),
            How::Uuid if postgres => {
                let all = format!("current_setting('podnest.word') || {text}");
                let hash = format!("encode(sha256(convert_to({all}, 'UTF8')), 'hex')");
                // Version 8 is for those with a meaning of one's own.
                let id = format!(
                    "(left({hash}, 12) || '8' || substr({hash}, 14, 3) || 'a' \
                     || substr({hash}, 18, 15))::uuid"
                );
                (id, format!("{text} LIKE '{SCRAMBLED}'"))
            }
            How::Uuid => {
                let hash = format!("SHA2(CONCAT(@podnest, {name}), 256)");
                let id = format!(
                    "CONCAT(LEFT({hash}, 12), '8', SUBSTR({hash}, 14, 3), 'a', \
                     SUBSTR({hash}, 18, 15))"
                );
                (id, format!("CAST({name} AS CHAR) LIKE '{SCRAMBLED}'"))
            }
            How::Year if postgres => {
                let year = format!("date_trunc('year', {name})::date");
                (year.clone(), format!("{name} = {year}"))
            }
            How::Year => {
                let year = format!("MAKEDATE(YEAR({name}), 1)");
                (year.clone(), format!("{name} = {year}"))
            }
            How::Bytes => {
                let hash = format!("UNHEX(SHA2(CONCAT(@podnest, {name}), 256))");
                (
                    format!("IF({name} = '', '', CONCAT('x', LEFT({hash}, {})))", part(31)),
                    format!("({name} = '' OR LEFT({name}, 1) = 'x')"),
                )
            }
            How::Text => {
                let hash = if postgres {
                    let all = format!("current_setting('podnest.word') || {text}");
                    format!("encode(sha256(convert_to({all}, 'UTF8')), 'hex')")
                } else {
                    format!("SHA2(CONCAT(@podnest, {name}), 256)")
                };
                let word = |most| {
                    if postgres {
                        format!("'x' || left({hash}, {})", part(most))
                    } else {
                        format!("CONCAT('x', LEFT({hash}, {}))", part(most))
                    }
                };
                let mail = if length < (1 + SHOWN + MAIL.len()) as u64 {
                    word(SHOWN)
                } else if postgres {
                    format!("{} || '{MAIL}'", word(SHOWN))
                } else {
                    format!("CONCAT({}, '{MAIL}')", word(SHOWN))
                };
                let is = if postgres { "~" } else { "REGEXP" };
                (
                    format!(
                        "CASE WHEN {text} = '' THEN '' WHEN {text} LIKE '%@%' THEN {mail} \
                         ELSE {} END",
                        word(SHOWN)
                    ),
                    format!("({text} = '' OR {text} {is} '^x[0-9a-f]*(@example[.]com)?$')"),
                )
            }
        })
    }

    /// Makes the random word, and keeps the database from doing anything beside.
    fn begin(self) -> &'static str {
        match self {
            // Triggers and rules could write the old text into another table.
            Self::Postgres => {
                "SET session_replication_role = replica;\n\
                 SELECT set_config('podnest.word',\n    \
                 gen_random_uuid()::text || gen_random_uuid()::text, false) \\g /dev/null\n\
                 SELECT lo_unlink(oid) FROM pg_largeobject_metadata \\g /dev/null\n"
            }
            _ => {
                "SET sql_mode = 'STRICT_ALL_TABLES', foreign_key_checks = 0, @podnest = HEX(RANDOM_BYTES(32));\n"
            }
        }
    }

    /// Runs SQL from its input.
    fn client(self, copy: &Source) -> ContainerCommand {
        let spec = &copy.database.spec;
        let login = ["-U", &spec.username, "-d", &spec.database];
        let client = match self {
            Self::Postgres => {
                let start = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"];
                return ContainerCommand::new([&start[..], &login].concat());
            }
            Self::MySql => "mysql",
            Self::MariaDb => "mariadb",
        };
        ContainerCommand::new([
            client,
            "-u",
            &spec.username,
            "--batch",
            "--raw",
            "--skip-column-names",
            "--binary-mode",
            "--default-character-set=utf8mb4",
            &spec.database,
        ])
        .env("MYSQL_PWD", spec.password.clone())
    }
}

/// The SQL for one table.
#[derive(Debug, PartialEq, Eq)]
struct Table {
    /// For people.
    name: String,
    change: String,
    /// Counts the rows that still hold something they must not.
    check: String,
}

/// What a person says about single columns, as patterns for `table.column`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rules<'a> {
    pub keep: &'a [String],
    /// Emptied, whatever kind it is. It wins over `keep`.
    pub hide: &'a [String],
}

fn is_of_framework(table: &str, columns: &[&Column]) -> bool {
    let table = &*table.to_lowercase();
    let mut names: Vec<_> = columns.iter().map(|column| column.name.to_lowercase()).collect();
    names.sort();
    OF_FRAMEWORKS.contains(&table)
        && (table != "migrations" || IN_MIGRATIONS.iter().any(|usual| names == *usual))
}

/// Whether one of the words in a name, such as `loginCode` or `sms_otp`, is in `OPENS`.
fn opens(name: &str) -> bool {
    let mut words = String::new();
    let mut small = false;
    for letter in name.chars() {
        if !letter.is_alphabetic() || (small && letter.is_uppercase()) {
            words.push(' ');
        }
        small = letter.is_lowercase();
        words.extend(letter.to_lowercase().filter(|letter| letter.is_alphabetic()));
    }
    words.split(' ').any(|word| OPENS.contains(&word))
}

/// Decides about every column.
fn plan(dialect: Dialect, columns: &[Column], rules: Rules<'_>) -> Result<Vec<Table>> {
    let mut tables: BTreeMap<(&str, &str), Vec<&Column>> = BTreeMap::new();
    for column in columns {
        tables.entry((&column.schema, &column.table)).or_default().push(column);
    }
    let mut plan = Vec::new();
    for ((schema, table), columns) in tables {
        let of_framework = is_of_framework(table, &columns);
        let shown = if ["", "public"].contains(&schema) {
            table.into()
        } else {
            format!("{schema}.{table}")
        };
        let (mut sets, mut checks, mut touched) = (Vec::new(), Vec::new(), Vec::new());
        for column in &columns {
            let name = dialect.name(&column.name);
            let full = format!("{shown}.{}", column.name);
            if column.touched == 1 {
                touched.push(format!("{name} = {name}"));
            }
            let listed = |list: &[String]| list.iter().any(|pattern| fits(pattern, &full));
            let hide = listed(rules.hide);
            if column.computed == 1 && hide {
                return Err(Error::conflict(format!(
                    "The database fills in the column {full} from others. Hide those instead."
                )));
            }
            if column.computed == 1 || (listed(rules.keep) && !hide) {
                continue;
            }
            // Prisma keeps error texts there, which can repeat a row.
            let harmless = of_framework && !column.name.eq_ignore_ascii_case("logs");
            let how = match if harmless { How::Stay } else { dialect.how(column) } {
                How::Stay if hide => How::Null,
                how => how,
            };
            if how == How::Null && column.required == 1 {
                return Err(Error::conflict(format!(
                    "Podnest does not know how to hide the column {full}, and it cannot be empty. \
                     If it holds nothing personal, list it as one that may stay."
                )));
            }
            if let Some((value, rule)) = dialect.change(column, how) {
                sets.push(format!("{name} = {value}"));
                checks.push(format!("({name} IS NULL OR {rule})"));
            }
        }
        if sets.is_empty() {
            continue;
        }
        // Without this, the time of the last change would be now in every row.
        sets.extend(touched);
        let mut place = dialect.name(table);
        if dialect == Dialect::Postgres {
            // Tables that take over the columns of another one are in the list themselves.
            let only = if columns[0].parts == 1 { "" } else { "ONLY " };
            place = format!("{only}{}.{place}", dialect.name(schema));
        }
        plan.push(Table {
            name: shown,
            change: format!("UPDATE {place} SET {};", sets.join(", ")),
            check: format!("SELECT COUNT(*) FROM {place} WHERE NOT ({});", checks.join(" AND ")),
        });
    }
    Ok(plan)
}

/// Hides everything in this copy that may not stay, and looks at every row afterwards.
pub async fn hide(copy: &Source, engine: &str, rules: Rules<'_>) -> Result<()> {
    let dialect = Dialect::of(engine)?;
    let (list, listed) = ask(copy, dialect, &dialect.columns()).await;
    if !listed {
        return Err(Error::conflict("The tables of the copy could not be listed."));
    }
    let (mut columns, mut triggers) = (Vec::new(), false);
    for line in list.lines().filter(|line| !line.trim().is_empty()) {
        let unread = |_| Error::conflict("The list of tables could not be read.");
        let note: Note = serde_json::from_str(line).map_err(unread)?;
        if let Some(problem) = note.problem {
            return Err(Error::conflict(problem));
        }
        triggers |= note.triggers > 0;
        let column: Column = serde_json::from_str(line).map_err(unread)?;
        if !column.name.is_empty() {
            columns.push(column);
        }
    }
    let tables = plan(dialect, &columns, rules)?;

    let mut script = dialect.begin().to_owned();
    // MySQL cannot switch triggers off, and in PostgreSQL some run always. In the second round they
    // only find what is hidden already.
    for _ in 0..if triggers { 2 } else { 1 } {
        for (at, table) in tables.iter().enumerate() {
            writeln!(script, "SELECT {at};\n{}", table.change).expect("a String takes everything");
        }
    }
    if dialect == Dialect::Postgres {
        // What it noted about the most frequent values.
        script += "ANALYZE;\n";
    }
    let (at, done) = ask(copy, dialect, &script).await;
    if !done {
        // Never with the words of the database, which can repeat a row.
        let table = at.lines().last().and_then(|at| tables.get(at.trim().parse::<usize>().ok()?));
        let name = table.map(|table| format!(" {}", table.name)).unwrap_or_default();
        return Err(Error::conflict(format!(
            "The table{name} does not take the hidden values, for example because only certain words \
             are allowed in a column. If such a column holds nothing personal, list it as one that \
             may stay."
        )));
    }

    let checks: String = tables.iter().map(|table| format!("{}\n", table.check)).collect();
    let (counts, done) = ask(copy, dialect, &checks).await;
    let counts: Vec<_> = counts.lines().map(str::trim).collect();
    if !done || counts.len() != tables.len() {
        return Err(Error::conflict("Podnest could not check that everything is hidden."));
    }
    if let Some(at) = counts.iter().position(|count| *count != "0") {
        let name = &tables[at].name;
        return Err(Error::conflict(format!(
            "Not everything in the table {name} could be hidden."
        )));
    }
    Ok(())
}

/// About how many bytes the copy needs on the disk. 0 if it does not say.
pub async fn size(copy: &Source, engine: &str) -> Result<u64> {
    let dialect = Dialect::of(engine)?;
    let question = match dialect {
        Dialect::Postgres => "SELECT pg_database_size(current_database());",
        _ => {
            "SELECT CAST(COALESCE(SUM(DATA_LENGTH + INDEX_LENGTH), 0) AS UNSIGNED) \
             FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE();"
        }
    };
    let (answer, _) = ask(copy, dialect, question).await;
    Ok(answer.trim().parse().unwrap_or_default())
}

/// What the database answered, and whether all of the script worked.
async fn ask(copy: &Source, dialect: Dialect, script: &str) -> (String, bool) {
    let input = std::io::Cursor::new(script.to_owned().into_bytes());
    let (name, command) = (&copy.database.spec.name, dialect.client(copy));
    let Ok(mut output) = copy.host.exec_stream_with(name, &command, Some(Box::pin(input))).await
    else {
        return (String::new(), false);
    };
    let (mut all, mut piece) = (Vec::new(), vec![0; 64 * 1024]);
    let done = loop {
        match output.read(&mut piece).await {
            Ok(0) => break true,
            Ok(count) if all.len() + count > LONGEST_ANSWER => return (String::new(), false),
            Ok(count) => all.extend_from_slice(&piece[..count]),
            Err(_) => break false,
        }
    };
    (String::from_utf8_lossy(&all).into_owned(), done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, kind: &str, required: u8) -> Column {
        Column {
            schema: "public".into(),
            table: "users".into(),
            name: name.into(),
            kind: kind.into(),
            required,
            ..Default::default()
        }
    }

    fn changed(dialect: Dialect, columns: &[Column], rules: Rules<'_>) -> Vec<String> {
        let tables = plan(dialect, columns, rules).unwrap();
        let all: String = tables.into_iter().map(|table| table.change).collect();
        let is_changed =
            |column: &&Column| all.contains(&format!("{} = ", dialect.name(&column.name)));
        columns.iter().filter(is_changed).map(|column| column.name.clone()).collect()
    }

    #[test]
    fn only_what_is_known_to_be_harmless_stays() {
        let columns = [
            column("id", "int8", 1),
            column("mail", "text", 1),
            column("born", "date", 0),
            column("place", "point", 0),
            column("made", "timestamptz", 1),
            column("token", "uuid", 1),
            column("smsCode", "int4", 1),
            column("encoded", "int4", 1),
            column("mood", "own uuid", 0),
        ];
        let all = |rules| changed(Dialect::Postgres, &columns, rules);
        assert_eq!(all(Rules::default()), ["mail", "born", "place", "token", "smsCode", "mood"]);
        let keep = ["users.*".to_owned()];
        assert_eq!(all(Rules { keep: &keep, hide: &[] }), Vec::<String>::new());
        let hide = ["users.born".to_owned()];
        assert_eq!(all(Rules { keep: &keep, hide: &hide }), ["born"]);
    }

    #[test]
    fn only_the_list_of_a_framework_stays() {
        let of = |table: &str, name| Column { table: table.into(), ..column(name, "text", 0) };
        let left = |columns: &[Column]| {
            plan(Dialect::Postgres, columns, Rules::default()).unwrap().is_empty()
        };
        assert!(
            left(&["id", "migration", "batch"].map(|name| of("migrations", name)))
                && left(&[of("Schema_Migrations", "x")])
        );
        assert!(!left(&[of("migrations", "name"), of("migrations", "ringed_by")]));
        assert!(!left(&["id", "name", "created_at"].map(|name| of("migrations", name))));
        assert!(!left(&[of("_prisma_migrations", "logs")]));
        let hide = ["schema_migrations.*".to_owned()];
        let rules = Rules { keep: &[], hide: &hide };
        let hidden = plan(Dialect::Postgres, &[of("schema_migrations", "version")], rules).unwrap();
        assert_eq!(hidden.len(), 1);
    }

    #[test]
    fn there_is_no_copy_if_a_column_is_unclear() {
        for (column, hide) in [(column("place", "point", 1), ""), (column("pay", "int8", 1), "*")] {
            let hide = [hide.to_owned()];
            let rules = Rules { keep: &[], hide: &hide };
            let error = plan(Dialect::Postgres, std::slice::from_ref(&column), rules).unwrap_err();
            assert!(error.public_message().contains(&column.name), "{error}");
        }
        assert!(Dialect::of("mongodb").is_err());
    }

    #[test]
    fn names_cannot_break_out() {
        let odd = Column { table: "a\"; DROP".into(), ..column("b\"`c", "text", 0) };
        let change = |dialect| plan(dialect, std::slice::from_ref(&odd), Rules::default()).unwrap();
        assert!(change(Dialect::Postgres)[0].change.contains(r#""a""; DROP" SET "b""`c""#));
        assert!(change(Dialect::MySql)[0].change.contains(r#"`a"; DROP` SET `b"``c`"#));
    }
}
