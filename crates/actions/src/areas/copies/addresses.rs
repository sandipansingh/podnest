//! Apps find each other and their databases by a service's slug, such as `shop-db` in
//! `postgres://app:secret@shop-db:5432/app`. A copy has a slug of its own, so its env vars must name
//! that one, or the copied app would look for a database that it cannot reach.

use std::collections::{BTreeSet, HashMap};

/// The old and the new slug of every service that was copied together.
#[derive(Debug, Default)]
pub struct Renamed(HashMap<String, String>);

impl Renamed {
    /// `old` has to be a slug. Nothing else is ever found.
    pub fn add(&mut self, old: impl Into<String>, new: impl Into<String>) {
        self.0.insert(old.into(), new.into());
    }

    /// The value of an env var with the new addresses. Only what is certainly the name of a host
    /// is replaced, because a slug such as `api` is also a usual word.
    ///
    /// Reads each part of the value once, however long it is and however many addresses there are.
    /// An imported file can hold both, and nothing else can be saved meanwhile.
    pub fn apply(&self, name: &str, value: &str) -> String {
        self.apply_except(name, value, &BTreeSet::new())
    }

    /// The same for a Compose project. Inside it, the names in its file win over the slugs of
    /// others, so `own` stay.
    pub fn apply_except(&self, name: &str, value: &str, own: &BTreeSet<String>) -> String {
        let new_of = |old: &str| if own.contains(old) { None } else { self.new_of(old) };
        if let (true, Some(new)) = (names_a_host(name), new_of(value)) {
            return new;
        }
        let mut users = Users { value, last_at: None, end: 0 };
        let mut done = String::with_capacity(value.len());
        let mut at = 0;
        while at < value.len() {
            let rest = &value[at..];
            // A whole word, so that `shop` is not found in `shop-2`.
            let word = rest.find(|c| !in_slug(c)).unwrap_or(rest.len());
            if word == 0 {
                let next = rest.chars().next().map_or(1, char::len_utf8);
                done.push_str(&rest[..next]);
                at += next;
                continue;
            }
            let more = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
            let word = if rest[..word].contains("--") {
                rest.find(|c| !more(c)).unwrap_or(rest.len())
            } else {
                word
            };
            let (old, after) = rest.split_at(word);
            let new = if is_host(&value[..at], after) { new_of(old) } else { None };
            // In `//shop:secret@db`, it is the name of a user.
            let new = new.filter(|_| !users.is_one(at + word));
            done.push_str(new.as_deref().unwrap_or(old));
            at += word;
        }
        done
    }

    /// `wiki--db` is the `db` of the Compose project `wiki`. A slug never holds two dashes.
    fn new_of(&self, old: &str) -> Option<String> {
        if let Some((project, part)) = old.split_once("--") {
            return Some(format!("{}--{part}", self.0.get(project)?));
        }
        self.0.get(old).cloned()
    }
}

fn in_slug(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
}

fn names_a_host(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["HOST", "HOSTNAME", "ADDR", "ADDRESS", "SERVER", "ENDPOINT"]
        .iter()
        .any(|end| name.ends_with(end))
}

/// Whether what stands between these two is a host, or the name of a user.
fn is_host(before: &str, after: &str) -> bool {
    let mut next = after.chars();
    let ends = next.next().is_none_or(|c| ":/?#),;&\"'".contains(c) || c.is_whitespace());
    let port = after.starts_with(':') && next.next().is_some_and(|c| c.is_ascii_digit());
    let certain = ["//", "@", "host="].iter().any(|start| before.ends_with(start));
    let possible = before.is_empty()
        || before.ends_with([',', '(', '[', '=', ';', '"', '\''])
        || before.ends_with(char::is_whitespace);
    (certain && ends) || (possible && port)
}

/// Finds out what stands before an `@`. Asked from the start to the end of the value, it looks at
/// each part only once.
struct Users<'a> {
    value: &'a str,
    /// The last `@` before `end`.
    last_at: Option<usize>,
    /// Up to where it has looked. There, the part with the user and the host is over.
    end: usize,
}

impl Users<'_> {
    fn is_one(&mut self, at: usize) -> bool {
        if at >= self.end {
            let rest = &self.value[at..];
            let part = rest.split(['/', '?', '#', ' ', '\n', '"', '\'']).next().unwrap_or_default();
            self.end = at + part.len();
            self.last_at = part.rfind('@').map(|found| at + found);
        }
        self.last_at.is_some_and(|last| last >= at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(name: &str, value: &str) -> String {
        let mut renamed = Renamed::default();
        renamed.add("shop", "shop-2");
        renamed.add("shop-2", "shop-3");
        renamed.add("db", "db-2");
        renamed.apply(name, value)
    }

    #[test]
    fn hosts_get_their_new_name() {
        for (old, new) in [
            ("postgres://app:pw@db:5432/app", "postgres://app:pw@db-2:5432/app"),
            ("postgres://db:db@db/db", "postgres://db:db@db-2/db"),
            ("redis://db", "redis://db-2"),
            ("http://shop:3000/shop", "http://shop-2:3000/shop"),
            ("mongodb://a:b@db:1,shop:2/x?y=shop", "mongodb://a:b@db-2:1,shop-2:2/x?y=shop"),
            ("app:pw@tcp(db:3306)/app", "app:pw@tcp(db-2:3306)/app"),
            ("jdbc:postgresql://db:5432/x", "jdbc:postgresql://db-2:5432/x"),
            ("host=db user=db port=5432", "host=db-2 user=db port=5432"),
            ("db:6379", "db-2:6379"),
            ("shop:1,shop-2:1", "shop-2:1,shop-3:1"),
            ("{\"url\":\"http://db\"}", "{\"url\":\"http://db-2\"}"),
        ] {
            assert_eq!(apply("X", old), new);
        }
        assert_eq!(apply("DB_HOST", "db"), "db-2");
        assert_eq!(apply("pghost", "shop"), "shop-2");
    }

    #[test]
    fn a_part_of_a_compose_project_gets_the_new_name_of_the_project() {
        assert_eq!(
            apply("X", "postgres://a:b@shop--my_db:5432"),
            "postgres://a:b@shop-2--my_db:5432"
        );
        assert_eq!(apply("X_HOST", "db--main"), "db-2--main");
        assert_eq!(apply("X", "http://other--db/x"), "http://other--db/x");
        let mut renamed = Renamed::default();
        renamed.add("db", "db-2");
        renamed.add("shop", "shop-2");
        let own = BTreeSet::from(["db".to_owned()]);
        let value = "postgres://a:b@db/x http://shop/";
        let new = "postgres://a:b@db/x http://shop-2/";
        assert_eq!(renamed.apply_except("X", value, &own), new);
        assert_eq!(renamed.apply_except("DB_HOST", "db", &own), "db");
    }

    #[test]
    fn everything_else_stays() {
        for same in [
            "",
            "db",
            "shop",
            "db:latest",
            "https://db.example.com",
            "https://example.com/db",
            "https://shop:db@example.com",
            "https://my-db:5432",
            "https://db-1:5432",
            "me@shop.example",
            "größe://ü db",
            "x:// y",
            "//Xdb:5432",
            "x_db:5432",
        ] {
            assert_eq!(apply("NAME", same), same);
        }
        assert_eq!(apply("DB_HOST", "db.example.com"), "db.example.com");
    }

    /// Took minutes before: every place where an address fits read all the rest, for each address.
    #[test]
    fn a_long_value_takes_no_longer_than_reading_it() {
        let mut renamed = Renamed::default();
        renamed.add("", "nothing");
        for number in 0..1_000 {
            renamed.add(format!("a-{number}"), "b");
        }
        renamed.add("a", "b");
        let start = std::time::Instant::now();
        for part in ["a", "a ", "a:1,", "//a:", "//a,", "@a", "=a-7:1;"] {
            let value = part.repeat(100_000);
            renamed.apply("X", &value);
        }
        assert_eq!(renamed.apply("X", &"a:1,".repeat(3)), "b:1,b:1,b:1,");
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }
}
