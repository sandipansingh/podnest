//! Finds the addresses that the value of an env var names.

use std::collections::BTreeSet;

/// An env var may hold a host and nothing around it if the last word of its name is one of these.
const HOST_NAMES: [&str; 18] = [
    "HOST",
    "HOSTS",
    "HOSTNAME",
    "ADDR",
    "ADDRS",
    "ADDRESS",
    "SERVER",
    "SERVERS",
    "BROKERS",
    "ENDPOINT",
    "ENDPOINTS",
    "URL",
    "URI",
    "NODES",
    // Known names without a line between the words.
    "PGHOST",
    "MYSQLHOST",
    "REDISHOST",
    "MONGOHOST",
];

/// The hosts in a value, in lower case and without their ports.
///
/// The answer shows that a secret holds a certain word, so a word only counts where a host stands.
/// Otherwise someone could guess a password by naming services after it.
pub fn hosts(name: &str, value: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    // postgres://user:password@host:5432/name
    for (at, mark) in value.match_indices("://") {
        let rest = &value[at + mark.len()..];
        let whole = |c: char| c.is_whitespace() || "\"'`<>\\".contains(c);
        let rest = rest.split(whole).next().unwrap_or_default();
        let (place, after) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        // The password may hold a `/` that is not escaped, and then `place` is a part of it.
        if after.contains('@') {
            continue;
        }
        add(&mut found, place.rsplit('@').next().unwrap_or_default());
    }
    // user:password@tcp(host:3306)/name, where the password may hold the same mark.
    if let Some((_, rest)) = value.rsplit_once("@tcp(") {
        add(&mut found, rest.split(')').next().unwrap_or_default());
    }
    // host=... port=... and Server=...;Database=...
    for part in value.split(|c: char| c.is_whitespace() || c == ';') {
        if let Some((key, place)) = part.split_once('=')
            && ["host", "server"].iter().any(|wanted| key.eq_ignore_ascii_case(wanted))
        {
            add(&mut found, place);
        }
    }
    let name = name.to_ascii_uppercase();
    let last = name.rsplit('_').next().unwrap_or_default();
    if !value.contains("://") && HOST_NAMES.contains(&last) {
        add(&mut found, value);
    }
    found
}

/// Adds the hosts of a text like `one:27017,two`.
fn add(found: &mut BTreeSet<String>, places: &str) {
    for place in places.split(',') {
        let place = place.trim();
        let (host, port) = place.split_once(':').unwrap_or((place, "0"));
        let port_fits =
            |c: char| c.is_ascii_digit() || "${}_".contains(c) || c.is_ascii_uppercase();
        if port.is_empty() || !port.chars().all(port_fits) {
            continue;
        }
        let fits = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if host.chars().all(fits) && !host.chars().all(|c| c.is_ascii_digit()) {
            found.insert(host.to_ascii_lowercase());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn finds(name: &str, value: &str, wanted: &[&str]) {
        let found: Vec<_> = hosts(name, value).into_iter().collect();
        assert_eq!(found, wanted, "{name}={value}");
    }

    #[test]
    fn an_address_names_its_host() {
        finds("DATABASE_URL", "postgres://shop:p%40ss@shop-db:5432/shop", &["shop-db"]);
        finds("API", "https://API.example.com/v1?x=1", &["api.example.com"]);
        finds("API", "http://api", &["api"]);
        finds("API", "http://api:${PORT}/", &["api"]);
        finds("SPRING", "jdbc:postgresql://shop-db/shop", &["shop-db"]);
        finds("CACHE", "redis://:se@cret@cache:6379#0", &["cache"]);
    }

    #[test]
    fn one_value_can_name_several() {
        finds("MONGO", "mongodb://u:p@one:27017,two:27017/shop?x=y", &["one", "two"]);
        finds("ORIGINS", "https://a.example.com, http://web:3000", &["a.example.com", "web"]);
        finds("JSON", r#"{"api":"http://api:80","db":"redis://cache"}"#, &["api", "cache"]);
    }

    #[test]
    fn connection_texts_name_their_host() {
        finds("DSN", "host=shop-db port=5432 user=shop password=x", &["shop-db"]);
        finds("DSN", "Server=shop-db,1433;Database=shop;Password=x", &["shop-db"]);
        finds("DSN", "shop:pass@tcp(shop-db:3306)/shop", &["shop-db"]);
    }

    #[test]
    fn a_bare_host_counts_only_if_the_name_says_it_is_one() {
        finds("DB_HOST", "shop-db", &["shop-db"]);
        finds("redis_addr", " cache:6379 ", &["cache"]);
        // Otherwise someone could guess a secret by naming a service after it.
        finds("DB_PASSWORD", "shop-db", &[]);
        finds("DB_NAME", "shop-db", &[]);
        finds("PASSWORD_HOSTILE", "shop-db", &[]);
    }

    #[test]
    fn other_values_name_nothing() {
        for value in ["", "://", "https://", "postgres://user:pass@", "3000", "[::1]:80"] {
            finds("SOME_URL", value, &[]);
        }
        finds("DB_HOST", "not a host", &[]);
        finds("DB_URL", "shop:password", &[]);
        finds("URL", "http://[fd00::1]:80/", &[]);
    }

    #[test]
    fn a_part_of_a_password_is_never_a_host() {
        finds("DB", "postgres://admin:x://guess@db/x", &["db"]);
        finds("DB", "postgres://admin:a,guess@db/x", &["db"]);
        // Not escaped, so the end of the host is not clear.
        finds("DB", "postgres://admin:12/guess@db/x", &[]);
        finds("DB", "postgres://admin:a,guess/b@db/x", &[]);
        finds("DB", "admin:x@tcp(guess)y@tcp(db:3306)/x", &["db"]);
        finds("GHOST", "guess", &[]);
        finds("CURL", "guess", &[]);
    }
}
