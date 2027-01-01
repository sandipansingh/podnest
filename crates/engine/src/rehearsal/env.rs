//! Leads the env vars of an app to the copy in place of the real database.

use std::collections::BTreeMap;

use podnest_actions::areas::{deploys::DeployEnv, env_vars::DatabasePart};
use podnest_core::{Error, Result, Secret};

/// The command shares the network of the copy.
const COPY: &str = "127.0.0.1";
/// What stands before the address in settings such as `host=shop-db`.
const KEYS: [&str; 7] = ["host", "hostname", "hostaddr", "server", "source", "addr", "address"];
/// The copy has no certificate, so a program that insists on one could not use it.
const WANTS_TLS: [&str; 9] = [
    "sslmode=require",
    "sslmode=verify",
    "ssl-mode=require",
    "ssl-mode=verify",
    "ssl=true",
    "ssl=1",
    "usessl=true",
    "tls=true",
    "sslaccept=",
];

/// The real database, as apps in its environment know it.
pub(super) struct Real<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub port: u16,
    /// Words that can be the same as the name, but are not its address.
    pub username: &'a str,
    pub database: &'a str,
}

/// Changes every env var that leads to the real database. An error if one is not understood, or if
/// there is none.
pub(super) fn lead_to_copy(
    env: &mut BTreeMap<String, Secret>,
    saved: &DeployEnv,
    real: &Real<'_>,
) -> Result<()> {
    let mut found = false;
    for (name, value) in env.iter_mut() {
        let part = saved.get(name).and_then(|saved| saved.database.as_ref());
        let part = part.filter(|from| from.database_id == real.id).map(|from| from.part);
        let changed = match part {
            Some(DatabasePart::Host) => Some(COPY.to_owned()),
            Some(part) if part != DatabasePart::Url => None,
            _ => changed(name, value.expose(), real)?,
        };
        if let Some(changed) = changed {
            let plain = changed.to_lowercase();
            if WANTS_TLS.iter().any(|wish| plain.contains(wish)) {
                return Err(Error::conflict(format!(
                    "{name} asks for an encrypted connection, and the copy has none."
                )));
            }
            *value = changed.into();
            found = true;
        }
    }
    if found {
        return Ok(());
    }
    Err(Error::conflict("No env var of the app holds the address of the database."))
}

/// The value with the address of the copy in it. `None` if it does not lead to the real database.
fn changed(key: &str, value: &str, real: &Real<'_>) -> Result<Option<String>> {
    let mut new = String::new();
    let mut done = 0;
    for (start, end) in words(value) {
        let word = &value[start..end];
        // Docker also knows it as `<name>.<network>`.
        let plain = word.split('.').next().unwrap_or_default();
        if !plain.eq_ignore_ascii_case(real.name) {
            continue;
        }
        match is_address(key, value, start, end, real) {
            Some(true) => {
                new.push_str(&value[done..start]);
                new.push_str(COPY);
                done = end;
            }
            Some(false) => {}
            None => {
                return Err(Error::conflict(format!(
                    "{key} names the database in a way that Podnest does not understand."
                )));
            }
        }
    }
    new.push_str(&value[done..]);
    Ok((done > 0).then_some(new))
}

/// Whether the word between these places is an address, and not a user, a password or the name of
/// the database inside the server. `None` if that is not clear.
fn is_address(key: &str, value: &str, start: usize, end: usize, real: &Real<'_>) -> Option<bool> {
    let (before, word, after) = (&value[..start], &value[start..end], &value[end..]);
    let ends = |c: char| "/?#\"'".contains(c) || c.is_whitespace();
    // `scheme://user:password@here,and-here:5432/database`
    if let Some(at) = before.rfind("//").map(|at| at + 2)
        && !before[at..].contains(ends)
    {
        let rest = &value[at..];
        let authority = &rest[..rest.find(ends).unwrap_or(rest.len())];
        return Some(authority.rfind('@').is_none_or(|last| at + last < start));
    }
    if before.ends_with(['@', '(']) {
        return Some(true);
    }
    // `host=here`, `"host": "here"`
    let stem = before.trim_end_matches(|c: char| "=:\"'".contains(c) || c.is_whitespace());
    if stem.len() < before.len() {
        let last = words(stem).last().filter(|(_, end)| *end == stem.len());
        let last = last.map(|(start, end)| stem[start..end].to_lowercase());
        if last.is_some_and(|last| KEYS.iter().any(|key| last.ends_with(key))) {
            return Some(true);
        }
    }
    let other = [real.username, real.database].iter().any(|one| one.eq_ignore_ascii_case(word));
    if before.is_empty() && after.is_empty() {
        let key = key.to_lowercase();
        return Some(!other || KEYS.iter().any(|one| key.contains(one)));
    }
    let port = format!(":{}", real.port);
    let has_port =
        after.strip_prefix(&port).is_some_and(|rest| !rest.starts_with(char::is_numeric));
    if has_port && (before.is_empty() || before.ends_with([',', ' '])) {
        return Some(true);
    }
    other.then_some(false)
}

/// Where each word that can be a host name begins and ends.
fn words(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let inside = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    text.split(move |c: char| !inside(c)).filter(|word| !word.is_empty()).map(|word| {
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        (start, start + word.len())
    })
}

#[cfg(test)]
mod tests {
    use podnest_actions::areas::{deploys::EnvValue, env_vars::FromDatabase};

    use super::*;

    /// Its user and its database have the same name as itself, as people often do.
    const SHOP: Real<'_> =
        Real { id: "svc_1", name: "shop", port: 5432, username: "shop", database: "shop" };

    fn lead(name: &str, value: &str, real: &Real<'_>) -> std::result::Result<String, String> {
        let mut env = BTreeMap::from([(name.to_owned(), Secret::from(value))]);
        let done = lead_to_copy(&mut env, &DeployEnv::new(), real);
        done.map(|()| env[name].expose().to_owned()).map_err(|error| error.public_message())
    }

    #[test]
    fn only_the_address_changes() {
        for (name, value, wanted) in [
            (
                "DATABASE_URL",
                "postgres://shop:p%40shop@shop:5432/shop?sslmode=prefer",
                "postgres://shop:p%40shop@127.0.0.1:5432/shop?sslmode=prefer",
            ),
            ("DB", "postgres://SHOP/shop", "postgres://127.0.0.1/shop"),
            ("DB", "jdbc:postgresql://shop:5432/shop", "jdbc:postgresql://127.0.0.1:5432/shop"),
            ("DB", "shop:secret@tcp(shop:3306)/shop", "shop:secret@tcp(127.0.0.1:3306)/shop"),
            ("DB", "host=shop user=shop dbname=shop", "host=127.0.0.1 user=shop dbname=shop"),
            (
                "DB",
                r#"{"host": "shop", "user": "shop"}"#,
                r#"{"host": "127.0.0.1", "user": "shop"}"#,
            ),
            ("DB", "Server=shop;Database=shop", "Server=127.0.0.1;Database=shop"),
            ("DB", "a://shop.podnest-env_1:5432/b", "a://127.0.0.1:5432/b"),
            ("PGHOST", "shop", "127.0.0.1"),
            ("DB", "shop:5432", "127.0.0.1:5432"),
        ] {
            assert_eq!(lead(name, value, &SHOP).as_deref(), Ok(wanted), "{value}");
        }
    }

    #[test]
    fn what_is_not_clear_is_refused() {
        let other = Real { name: "shop-db", ..SHOP };
        let error = lead("SETTINGS", "connect shop-db now", &other).unwrap_err();
        assert!(error.contains("SETTINGS names the database"), "{error}");
        let error = lead("DB", "postgres://u:p@shop-db/x?sslmode=require", &other).unwrap_err();
        assert!(error.contains("encrypted"), "{error}");
        for value in ["postgres://u:p@my-shop-db:5432/x", "postgres://shop-db:p@else/x", ""] {
            let error = lead("DB", value, &other).unwrap_err();
            assert!(error.contains("No env var"), "{value}: {error}");
        }
        assert!(lead("PGUSER", "shop", &SHOP).unwrap_err().contains("No env var"));
    }

    #[test]
    fn parts_of_a_connected_database_are_known_without_guessing() {
        let part = |part, value: &str| EnvValue {
            value: value.into(),
            build_time: false,
            secret: true,
            store: None,
            database: Some(FromDatabase { database_id: "svc_1".into(), part }),
        };
        let saved = DeployEnv::from([
            ("A".to_owned(), part(DatabasePart::Host, "shop")),
            ("B".to_owned(), part(DatabasePart::Name, "shop")),
            ("C".to_owned(), part(DatabasePart::Password, "x //shop y")),
        ]);
        let mut env: BTreeMap<_, _> =
            saved.iter().map(|(name, value)| (name.clone(), value.value.clone())).collect();
        lead_to_copy(&mut env, &saved, &SHOP).unwrap();
        let values: Vec<_> = env.values().map(|value| value.expose().to_owned()).collect();
        assert_eq!(values, ["127.0.0.1", "shop", "x //shop y"]);
    }
}
