//! Finds passwords, keys and tokens that stand in a text, so that no template holds one.
//!
//! It looks at names, such as `DB_PASSWORD: …`, and at what tokens look like. It would rather refuse
//! too much, because there is always a way out: `${NAME}` in the text, and a value for each install.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// No more of a value is looked at, or a large text could hold up everybody else. A longer one counts
/// as written out.
const LONGEST: usize = 500;

/// What a name has in it, in capitals and with `_` for `-` and `.`.
const NAMES: &[&str] = &[
    "PASSWORD",
    "PASSWD",
    "PASSPHRASE",
    "PASS_",
    "PWD_",
    "SECRET",
    "TOKEN",
    "CREDENTIAL",
    "API_KEY",
    "APIKEY",
    "ACCESS_KEY",
    "ACCESSKEY",
    "PRIVATE_KEY",
    "PRIVATEKEY",
    "MASTERAUTH",
];
const ENDS: &[&str] = &["PASS", "PWD", "_PW", "_KEY", "SALT", "_PIN", "_AUTH", "_PSK", "WEBHOOK"];
/// Names of numbers and places beside a secret, such as `TOKEN_LIFETIME`.
const NUMBERS: &[&str] = &[
    "MIN",
    "MAX",
    "LENGTH",
    "TTL",
    "EXPIRY",
    "EXPIRE",
    "EXPIRES",
    "EXPIRATION",
    "LIFETIME",
    "AGE",
    "TIMEOUT",
    "ROUNDS",
    "SECONDS",
    "MINUTES",
    "HOURS",
    "DAYS",
    "LIMIT",
    "SIZE",
    "COUNT",
    "TOKENS",
];
const PLACES: &[&str] = &["FILE", "PATH", "DIR", "KEY", "FOLDER"];
/// Switches, and nothing at all.
const PLAIN: &[&str] =
    &["", "true", "false", "yes", "no", "on", "off", "null", "none", "~", "0", "1"];
/// A program in a file asks for the value itself.
const ASKS: &[&str] =
    &["os.environ", "os.getenv", "process.env", "getenv(", "env(", "ENV[", "ENV.fetch", "$("];

static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"(?m)(^\s*)?(["']?)([A-Za-z_$][A-Za-z0-9_.\-]*)["']?\]?[ \t]*(=>|:=|[:=])([ \t]*)"#)
});
static FLAG: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"(?:^|[\s"'\[,])--?([A-Za-z][A-Za-z0-9_\-]*)["']?[\s,]+["']?"#));
/// Files that write a password in a way of their own.
static OWN_WAYS: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"(?m)(?:^\s*(requirepass|masterauth|password|passwd|secret|psk)[ \t]+["']?"#,
        r#"|<([A-Za-z][A-Za-z0-9_.\-]*)>\s*)"#
    ))
});
/// Programs that take a password after a short flag: `-a` for the first two, `-p` for the others.
static PROGRAM: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(redis-cli|valkey-cli)\b|(?:mysql|mariadb)(?:-?admin|-?dump)?\b"));
static FLAG_A: LazyLock<Regex> = LazyLock::new(|| regex(r#"\s["']?-a["',\s]+"#));
static FLAG_P: LazyLock<Regex> = LazyLock::new(|| regex(r#"\s["']?-p"#));
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"[A-Za-z][A-Za-z0-9+.\-]*://[^\s/:@"']*:([^\s/"']+)@"#));
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"\$\{([A-Za-z_][A-Za-z0-9_.]*)(?::?([-?+])([^{}]*))?\}|\$([A-Za-z_][A-Za-z0-9_]*)")
});
static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"-----BEGIN [A-Z ]*PRIVATE KEY",
        r"|\b(?:gh[pousr]_|github_pat_|glpat-|sk-|sk_live_|sk_test_|rk_live_|whsec_|xox[abeoprs]-)",
        r"[A-Za-z0-9_\-]{10}",
        r"|\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        r"|\bAIza[A-Za-z0-9_\-]{30}",
        r"|\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.",
        r"|\$2[abxy]\$\d\d\$|\$apr1\$|\$argon2|\$6\$",
    ))
});
static RANDOM: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(sha\d+[:\-]|[:@#])?([A-Za-z0-9+]{32,})"));

fn regex(text: &str) -> Regex {
    Regex::new(text).expect("the pattern is right")
}

/// Whether an env var or a setting with this name usually holds a secret.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.to_uppercase().replace(['-', '.'], "_");
    let public = name.contains("PUBLIC") || name.contains("TOKENIZE");
    !public
        && (NAMES.iter().any(|part| name.contains(part))
            || ENDS.iter().any(|end| name.ends_with(end)))
}

/// Says where a text holds a secret, in words that never repeat it. `None` if nothing was found.
pub fn find_in(text: &str) -> Option<String> {
    for (number, line) in text.lines().enumerate() {
        if let Some(what) = in_line(line) {
            return Some(format!("Line {} has {what}", number + 1));
        }
    }
    // A key can be split over lines.
    in_line(text).map(|what| format!("It has {what}"))
}

fn in_line(text: &str) -> Option<String> {
    if TOKENS.is_match(text) {
        return Some("something that looks like a key or a token".to_owned());
    }
    let value_of = |name: &str| format!("a fixed value for {name}");
    for found in PAIR.captures_iter(text) {
        let (name, sign, gap) = (&found[3], &found[4], &found[5]);
        let rest = &text[found.get(0).unwrap().end()..];
        // `image: secret-tool:1` and `db-secrets:/data` are no pairs.
        let glued = sign == ":" && gap.is_empty() && !rest.is_empty();
        let starts = found.get(1).is_some() || !found[2].is_empty();
        if glued && !starts || sign == "=" && rest.starts_with(['=', '~']) {
            continue;
        }
        if is_secret_name(name) && is_fixed(name, value_at(rest)) {
            return Some(value_of(name));
        }
    }
    for found in FLAG.captures_iter(text) {
        let value = value_at(&text[found.get(0).unwrap().end()..]);
        let name = &found[1];
        if (is_secret_name(name) || name == "requirepass")
            && !value.starts_with('-')
            && is_fixed(name, value)
        {
            return Some(value_of(&format!("--{name}")));
        }
    }
    for found in OWN_WAYS.captures_iter(text) {
        let value = value_at(&text[found.get(0).unwrap().end()..]);
        let name = found.iter().skip(1).flatten().next().unwrap().as_str();
        let is_tag = found.get(2).is_some();
        // What follows a tag is its value, unless that is another tag.
        if is_tag && (!is_secret_name(name) || value.is_empty()) {
            continue;
        }
        if !value.starts_with([':', '=']) && is_fixed(name, value) {
            return Some(value_of(name));
        }
    }
    for found in PROGRAM.captures_iter(text) {
        let rest = start_of(&text[found.get(0).unwrap().end()..]);
        let line = rest.lines().next().unwrap_or_default();
        let flag = if found.get(1).is_some() { &FLAG_A } else { &FLAG_P };
        let Some(flag) = flag.find(line) else { continue };
        let value = value_at(&line[flag.end()..]);
        if !value.starts_with([':', '=']) && is_fixed(&found[0], value) {
            return Some(value_of(&found[0]));
        }
    }
    if ADDRESS.captures_iter(text).any(|found| is_literal(&found[1])) {
        return Some("an address with a password in it".to_owned());
    }
    for found in REFERENCE.captures_iter(text) {
        let fallback = found.get(2).is_some_and(|sign| sign.as_str() != "?");
        let Some(name) = found.get(1).filter(|_| fallback) else { continue };
        if is_secret_name(name.as_str()) && is_fixed(name.as_str(), &found[3]) {
            return Some(value_of(name.as_str()));
        }
    }
    let random = RANDOM.captures_iter(text).any(|found| {
        let word = &found[2];
        let before = found.get(1).map_or("", |before| before.as_str());
        let commit = word.len() == 40 && !before.is_empty();
        let mixed = word.contains(|c: char| c.is_ascii_digit())
            && word.contains(|c: char| c.is_ascii_alphabetic());
        mixed && !commit && !before.starts_with("sha")
    });
    random.then(|| "a long random text, which looks like a key".to_owned())
}

/// Enough of it, and never less than `LONGEST` if there is more.
fn start_of(text: &str) -> &str {
    &text[..text.ceil_char_boundary(LONGEST)]
}

/// The start of a value, up to where it can end. Enough to see whether anything is there.
fn value_at(text: &str) -> &str {
    if let Some(quote) = text.chars().next().filter(|c| "\"'`".contains(*c)) {
        let inner = start_of(&text[1..]);
        return &inner[..inner.find(quote).unwrap_or(inner.len())];
    }
    let text = start_of(text);
    let mut inside = false;
    for (at, c) in text.char_indices() {
        match c {
            '{' if text[..at].ends_with('$') => inside = true,
            '}' if inside => inside = false,
            _ if inside && c != '\n' => {}
            ',' | ';' | '"' | '\'' | '`' | '}' | '<' => return &text[..at],
            '#' if at == 0 => return "",
            c if c.is_whitespace() => return &text[..at],
            _ => {}
        }
    }
    text
}

/// Whether a value is written out, and is none of those that a name like this may have.
fn is_fixed(name: &str, value: &str) -> bool {
    // More of the file, or the name of a value that is looked at in its own place.
    let more = value.starts_with(['[', '{', '*']) || ASKS.iter().any(|ask| value.starts_with(ask));
    value.len() >= LONGEST || !more && is_written_out(name, value)
}

/// The same for a value that was read, so that all of its signs are a part of it.
fn is_written_out(name: &str, value: &str) -> bool {
    let value = value.trim();
    let name = name.to_uppercase().replace(['-', '.'], "_");
    let word = |words: &[&str]| name.split('_').any(|part| words.contains(&part));
    let last = |words: &[&str]| words.iter().any(|end| name.ends_with(end));
    let number = value.parse::<f64>().is_ok()
        || value.trim_end_matches(char::is_alphabetic).parse::<u32>().is_ok();
    let fine = PLAIN.contains(&value.to_lowercase().as_str())
        || number && word(NUMBERS)
        || last(PLACES) && !name.contains("PASS_KEY") && value.starts_with(['/', '.'])
        || last(&["FILE", "PATH", "DIR"]) && !value.contains(char::is_whitespace);
    !fine && is_literal(value)
}

/// Whether anything is left when all `${NAME}` are taken out. What stands behind `:-` is left.
fn is_literal(value: &str) -> bool {
    let rest = REFERENCE.replace_all(value, |found: &regex::Captures| {
        match found.get(2).map(|sign| sign.as_str()) {
            Some("-" | "+") => found[3].to_owned(),
            _ => String::new(),
        }
    });
    !rest.trim().is_empty()
}

/// The same for a file that was read: text can be written in YAML in many ways, such as on several
/// lines or with escapes.
pub fn find_in_values(file: &Value) -> Option<String> {
    let secrets = file.get("secrets").and_then(Value::as_object);
    for (name, secret) in secrets.into_iter().flatten() {
        if secret.get("content").and_then(Value::as_str).is_some_and(is_literal) {
            return Some(format!("It has a fixed value for the secret {name}"));
        }
    }
    walk(file)
}

fn walk(value: &Value) -> Option<String> {
    match value {
        Value::Array(all) => all.iter().find_map(walk),
        Value::Object(all) => {
            // `- name: DB_PASSWORD` with a `value` beside it.
            let named = ["name", "key"].iter().find_map(|key| all.get(*key)?.as_str());
            let pairs = all.iter().map(|(name, value)| (name.as_str(), value));
            let beside = named.into_iter().filter_map(|name| Some((name, all.get("value")?)));
            pairs.chain(beside).find_map(|(name, value)| {
                let text = match value {
                    Value::String(text) => text.clone(),
                    Value::Number(number) => number.to_string(),
                    _ => return walk(value),
                };
                if is_secret_name(name) && is_written_out(name, &text) {
                    return Some(format!("It has a fixed value for {name}"));
                }
                walk(value)
            })
        }
        Value::String(text) => in_line(text).map(|what| format!("It has {what}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn secrets_are_found_and_never_repeated() {
        for text in [
            "POSTGRES_PASSWORD: hunter2",
            "  \"db_password\": \"hunter2\",",
            "- POSTGRES_PASSWORD=hunter2",
            "- 'DB_PASS=hunter2'",
            "# DB_PASSWORD=hunter2",
            "password:hunter2",
            "password = hunter2 ; old",
            "{ STRIPE_KEY: hunter2, A: b }",
            "PASSWORD: ${DB_PASSWORD:-hunter2}",
            "PASSWORD: ${DB_PASSWORD-hunter2}",
            "URL: https://x/${API_TOKEN:-hunter2}",
            "PASSWORD: hunter2${NOTHING}",
            "URL: postgres://app:hunter2@db/app",
            "URL: redis://:hunter2@cache:6379",
            "URL: postgres://app:${X:-hunter2}@db/app",
            "GET /x?api_key=hunter2&a=b",
            "command: redis-server --requirepass hunter2",
            "command: [\"redis-server\", \"--requirepass\", \"hunter2\"]",
            "command: app --admin-password=hunter2",
            "test: redis-cli -a hunter2 ping",
            "test: mysqladmin ping -uroot -phunter2",
            "requirepass hunter2",
            "<adminPassword>hunter2</adminPassword>",
            "PASSWORD: >-",
            "ADMIN_PIN: 4321",
            "x: ghp_hunter2hunter2hunter2",
            "x: AKIAIOSFODNN7EXAMPLE",
            "x: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.hunter2",
            "x: 0123456789abcdef0123456789abcdef",
            "users: dana:$2y$10$hunter2",
            "-----BEGIN RSA PRIVATE KEY-----",
        ] {
            let found = find_in(text).unwrap_or_else(|| panic!("not found: {text}"));
            assert!(!found.contains("hunter2") && !found.contains("4321"), "{found}");
        }
        assert!(find_in("a: b\nDB_PASSWORD: x").unwrap().starts_with("Line 2 has a fixed value"));
    }

    #[test]
    fn a_usual_file_is_fine() {
        for text in [
            "POSTGRES_PASSWORD: ${DB_PASSWORD}",
            "POSTGRES_PASSWORD: ${DB_PASSWORD:?Choose one}",
            "- POSTGRES_PASSWORD=$DB_PASSWORD",
            "POSTGRES_PASSWORD:",
            "POSTGRES_PASSWORD: \"\"",
            "POSTGRES_PASSWORD: ${DB_PASSWORD:-} # given",
            "MYSQL_ALLOW_EMPTY_PASSWORD: \"yes\"",
            "POSTGRES_PASSWORD_FILE: /run/secrets/db_password",
            "TOKEN_LIFETIME: 3600",
            "PASSWORD_MIN_LENGTH: 12",
            "MAX_TOKENS: 4096",
            "URL: postgres://app:${DB_PASSWORD}@db:5432/app",
            "URL: https://example.com:8080/a@b",
            "image: acme/secret-server:2.1",
            "image: ghcr.io/acme/token-api:1.2@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "volumes: [db-secrets:/data]",
            "secrets: [db_password]",
            "secrets:",
            "command: redis-server --requirepass ${REDIS_PASSWORD}",
            "command: [\"redis-server\", \"--requirepass\", \"${REDIS_PASSWORD}\"]",
            "test: redis-cli -a ${REDIS_PASSWORD} ping",
            "test: [\"CMD-SHELL\", \"pg_isready -U app\"]",
            "test: mysqladmin ping -uroot -p${DB_PASSWORD}",
            "password = os.environ[\"DB_PASSWORD\"]",
            "ssl_certificate_key /etc/nginx/key.pem;",
            "proxy_set_header X-Real-IP $remote_addr;",
            "NEXT_PUBLIC_API_KEY: abc",
            "TZ: Europe/Berlin",
        ] {
            assert_eq!(find_in(text), None, "{text}");
        }
    }

    #[test]
    fn other_ways_to_write_yaml_are_seen_too() {
        let service = |env| json!({ "services": { "a": { "environment": env } } });
        for file in [
            service(json!({ "DB_PASSWORD": "hunter2" })),
            service(json!({ "DB_PASSWORD": 1234 })),
            service(json!(["DB_PASSWORD=hunter2"])),
            service(json!([{ "name": "DB_PASSWORD", "value": "hunter2" }])),
            json!({ "secrets": { "a": { "content": "hunter2" } } }),
        ] {
            let found = find_in_values(&file).unwrap_or_else(|| panic!("not found: {file}"));
            assert!(!found.contains("hunter2"), "{found}");
        }
        for file in [
            service(json!({ "DB_PASSWORD": "${DB_PASSWORD}", "B": null })),
            json!({ "secrets": { "a": { "content": "${A}" }, "b": { "environment": "B" } } }),
        ] {
            assert_eq!(find_in_values(&file), None);
        }
    }

    /// One team must not hold up the others: this runs while nothing else can be changed.
    #[test]
    fn a_large_text_is_read_in_one_go() {
        for part in [
            "x_KEY=$(",
            "x_KEY=${A}",
            "\"x_KEY=[",
            "--x_KEY $(",
            "<x_KEY>[",
            "mysql <a>",
            "redis-cli ${A:-b}",
            "a://b:${A}@",
            "${A:-$B",
            "-----BEGIN ",
        ] {
            let text = part.repeat((512 << 10) / part.len());
            let start = std::time::Instant::now();
            find_in(&text);
            find_in_values(&json!({ "a": text }));
            // An optimised build is far faster than this one.
            assert!(start.elapsed().as_secs() < 10, "{part}: {:?}", start.elapsed());
        }
    }

    #[test]
    fn a_value_too_long_to_look_at_is_refused() {
        let long = "${A}".repeat(200);
        assert!(find_in(&format!("DB_PASSWORD: {long}")).is_some());
        assert!(find_in(&format!("DB_PASSWORD: \"{long}\"")).is_some());
        assert!(find_in(&format!("NAME: {long}")).is_none());
    }

    /// Nothing more follows a value that was read, so these signs are a part of it.
    #[test]
    fn a_read_value_can_start_with_any_sign() {
        for value in ["*hunter2", "[hunter2", "{hunter2", "$(hunter2"] {
            let file = json!({ "environment": { "DB_PASSWORD": value } });
            assert!(find_in_values(&file).is_some(), "{value}");
        }
    }
}
