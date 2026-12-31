//! Apps find each other and their databases by a service's slug, such as `shop-db` in
//! `postgres://app:secret@shop-db:5432/app`. A copy has a slug of its own, so its env vars must name
//! that one, or the copied app would look for a database that it cannot reach.

/// The old and the new slug of every service that was copied together.
#[derive(Debug, Default)]
pub struct Renamed(Vec<(String, String)>);

impl Renamed {
    pub fn add(&mut self, old: impl Into<String>, new: impl Into<String>) {
        self.0.push((old.into(), new.into()));
    }

    /// The value of an env var with the new addresses. Only what is certainly the name of a host
    /// is replaced, because a slug such as `api` is also a usual word.
    pub fn apply(&self, name: &str, value: &str) -> String {
        if self.0.iter().any(|(old, _)| old == value) && names_a_host(name) {
            // All at once, so that one new name is never taken for another old one.
            let (_, new) = self.0.iter().find(|(old, _)| old == value).expect("just found");
            return new.clone();
        }
        let mut done = String::with_capacity(value.len());
        let mut at = 0;
        while let Some(next) = value[at..].chars().next() {
            let (before, rest) = value.split_at(at);
            let found = self.0.iter().find(|(old, _)| {
                rest.strip_prefix(old.as_str()).is_some_and(|after| is_host(before, after))
            });
            if let Some((old, new)) = found {
                done.push_str(new);
                at += old.len();
            } else {
                done.push(next);
                at += next.len_utf8();
            }
        }
        done
    }
}

fn names_a_host(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["HOST", "HOSTNAME", "ADDR", "ADDRESS", "SERVER", "ENDPOINT"]
        .iter()
        .any(|end| name.ends_with(end))
}

/// Whether what stands between these two is a host.
fn is_host(before: &str, after: &str) -> bool {
    // In `//shop:secret@db`, it is the name of a user.
    let authority = after.split(['/', '?', '#', ' ', '\n', '"', '\'']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let mut next = after.chars();
    let ends = next.next().is_none_or(|c| ":/?#),;&\"'".contains(c) || c.is_whitespace());
    let port = after.starts_with(':') && next.next().is_some_and(|c| c.is_ascii_digit());
    let certain = ["//", "@", "host="].iter().any(|start| before.ends_with(start));
    let possible = before.is_empty()
        || before.ends_with([',', '(', '[', '=', ';', '"', '\''])
        || before.ends_with(char::is_whitespace);
    (certain && ends) || (possible && port)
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
        ] {
            assert_eq!(apply("NAME", same), same);
        }
        assert_eq!(apply("DB_HOST", "db.example.com"), "db.example.com");
    }
}
