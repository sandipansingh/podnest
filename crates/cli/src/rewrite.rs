//! Points env vars at the tunnel instead of the database's address inside the project.

use std::collections::BTreeMap;

const HERE: &str = "127.0.0.1";

/// A database, and the port on this computer that leads to it.
pub struct Route<'a> {
    pub host: &'a str,
    pub port: u16,
    pub local: u16,
}

/// How a value names the database.
#[derive(PartialEq, Eq)]
enum Names {
    Not,
    /// The value is only the host. The port is in another env var.
    HostOnly,
    /// The value with the tunnel in its place.
    As(String),
    Unclear,
}

impl Route<'_> {
    /// The same address, through the tunnel. Nothing if it does not name the database.
    pub fn here(&self, url: &str) -> Option<String> {
        match self.find("", url) {
            Names::As(url) => Some(url),
            _ => None,
        }
    }

    pub fn is_named_in(&self, name: &str, value: &str) -> bool {
        self.find(name, value) != Names::Not
    }

    fn find(&self, name: &str, value: &str) -> Names {
        let Self { host, port, local } = self;
        if value == *host {
            // Users and databases often have the same name as the host.
            let name = name.to_uppercase();
            let is_host = ["HOST", "SERVER", "ADDR"].iter().any(|word| name.contains(word));
            return if is_host { Names::HostOnly } else { Names::Not };
        }
        let with_port = format!("{host}:{port}");
        let here = format!("{HERE}:{local}");
        let (before, hosts, after, is_url) = match value.split_once("://") {
            Some((scheme, rest)) => {
                let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
                let start = rest[..end].rfind('@').map_or(0, |at| at + 1);
                let start = scheme.len() + 3 + start;
                let end = scheme.len() + 3 + end;
                (&value[..start], &value[start..end], &value[end..], true)
            }
            None => ("", value, "", false),
        };
        let mut found = false;
        let hosts: Vec<_> = hosts
            .split(',')
            .map(|one| {
                let is_it = one == with_port || is_url && one == *host;
                found |= is_it;
                if is_it { &*here } else { one }
            })
            .collect();
        if found {
            return Names::As(format!("{before}{}{after}", hosts.join(",")));
        }
        let part_names_it = |part: &str| {
            let host_is = part.split_once('=').is_some_and(|(_, is)| is == *host);
            let key = part.split('=').next().unwrap_or_default().to_lowercase();
            host_is && (key.contains("host") || key.contains("server")) || part == with_port
        };
        let parts = |c: char| c.is_whitespace() || c == ';' || c == ',';
        if !is_url && value.split(parts).any(part_names_it) { Names::Unclear } else { Names::Not }
    }
}

/// Changes the values in place. Returns the names of those that still name the database, because
/// they are written in a way this does not understand.
pub fn rewrite(vars: &mut BTreeMap<String, String>, route: &Route) -> Vec<String> {
    let mut left = Vec::new();
    for name in vars.keys().cloned().collect::<Vec<_>>() {
        match route.find(&name, &vars[&name]) {
            Names::Not => {}
            Names::As(value) => {
                vars.insert(name, value);
            }
            Names::HostOnly => {
                let port_name = name.replace("HOST", "PORT");
                let port = vars.get(&port_name);
                if port_name != name && port.is_some_and(|port| *port == route.port.to_string()) {
                    vars.insert(port_name, route.local.to_string());
                    vars.insert(name, HERE.to_owned());
                } else {
                    left.push(name);
                }
            }
            Names::Unclear => left.push(name),
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(vars: &[(&str, &str)]) -> (BTreeMap<String, String>, Vec<String>) {
        let pair = |(name, value): &(&str, &str)| ((*name).to_owned(), (*value).to_owned());
        let mut vars = vars.iter().map(pair).collect();
        let left = rewrite(&mut vars, &Route { host: "db", port: 5432, local: 6000 });
        (vars, left)
    }

    #[track_caller]
    fn becomes(value: &str, expected: &str) {
        let (vars, left) = after(&[("X", value)]);
        assert_eq!((&*vars["X"], left.len()), (expected, 0));
    }

    #[test]
    fn addresses_lead_to_the_tunnel() {
        becomes("postgres://u:p@db:5432/shop?a=b", "postgres://u:p@127.0.0.1:6000/shop?a=b");
        becomes("postgres://db/shop", "postgres://127.0.0.1:6000/shop");
        becomes("redis://db", "redis://127.0.0.1:6000");
        becomes("db:5432", "127.0.0.1:6000");
        becomes("a:1,db:5432", "a:1,127.0.0.1:6000");
    }

    #[test]
    fn other_places_with_a_similar_name_stay() {
        for value in
            ["postgres://db-2:5432/x", "http://my.db:5432", "http://db:80/", "dbx", "/db/x"]
        {
            becomes(value, value);
        }
        // Only the host is changed, not a user, password or database of the same name.
        becomes("postgres://db:db@db:5432/db", "postgres://db:db@127.0.0.1:6000/db");
    }

    #[test]
    fn a_host_and_a_port_in_two_vars_are_changed_together() {
        let (vars, left) = after(&[
            ("DB_HOST", "db"),
            ("DB_PORT", "5432"),
            ("OTHER_PORT", "5432"),
            ("PGHOST", "db"),
        ]);
        assert_eq!(vars["DB_HOST"], "127.0.0.1");
        assert_eq!(vars["DB_PORT"], "6000");
        assert_eq!(vars["OTHER_PORT"], "5432");
        // Without a port next to it the app would ask at 5432, where the tunnel is not.
        assert_eq!(left, ["PGHOST"]);
    }

    #[test]
    fn a_user_with_the_same_name_as_the_host_stays() {
        let (vars, left) = after(&[("DB_USER", "db"), ("DB_NAME", "db")]);
        assert_eq!((&*vars["DB_USER"], &*vars["DB_NAME"], left.len()), ("db", "db", 0));
    }

    #[test]
    fn what_is_not_understood_is_named() {
        let (vars, left) = after(&[("DSN", "host=db port=5432 user=x")]);
        assert_eq!(vars["DSN"], "host=db port=5432 user=x");
        assert_eq!(left, ["DSN"]);
    }
}
