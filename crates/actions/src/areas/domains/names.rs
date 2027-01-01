//! What people may type for a domain, a path and headers.

use std::collections::BTreeMap;

use podnest_core::{Error, Result};

/// Most of these belong to one connection, and setting them would break the answers. A cookie could
/// take the place of Podnest's own.
const NOT_FOR_PEOPLE: [&str; 9] = [
    "connection",
    "content-encoding",
    "content-length",
    "keep-alive",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// A domain for an app, or all names one level below it, such as `*.shop.com`.
pub fn read_name(field: &str, text: &str) -> Result<String> {
    match text.trim().strip_prefix("*.") {
        Some(base) => Ok(format!("*.{}", read_host(field, base)?)),
        None => read_host(field, text),
    }
}

/// `shop.com` for `*.shop.com`.
pub fn star_of(host: &str) -> Option<&str> {
    host.strip_prefix("*.")
}

/// Whether visitors of this name end up at the star, if no other site has the name.
pub fn star_covers(star: &str, host: &str) -> bool {
    star_of(star).is_some_and(|base| host.split_once('.').is_some_and(|(_, above)| above == base))
}

/// A domain in small letters without a dot at the end. Names with other letters than a to z need
/// their `xn--` form, which browsers and the dashboard make by themselves.
pub fn read_host(field: &str, text: &str) -> Result<String> {
    let host = text.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.starts_with("*.") {
        return Err(Error::invalid(field, "Write one name here, without a *."));
    }
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    // The last part of a domain is never a number, so this also refuses IP addresses.
    let ending = labels.last().is_some_and(|last| last.bytes().any(|b| b.is_ascii_alphabetic()));
    if labels.len() < 2 || host.len() > 253 || !ending || !labels.into_iter().all(label) {
        let message = "This is not a domain. Write it like shop.com or www.shop.com.";
        return Err(Error::invalid(field, message));
    }
    Ok(host)
}

pub(crate) fn check_path(path: &str) -> Result<()> {
    let fine = |b: u8| b.is_ascii_alphanumeric() || b"/-._~".contains(&b);
    let steps = path.split('/').any(|part| part == "." || part == "..");
    if path.starts_with('/')
        && path.len() <= 200
        && path.bytes().all(fine)
        && !path.contains("//")
        && !steps
    {
        return Ok(());
    }
    let message = "A path starts with / and holds only the letters a to z, digits and - . _ ~ /.";
    Err(Error::invalid("path", message))
}

/// Whether Caddy can add these to the answers of a site.
pub fn check_headers(headers: &BTreeMap<String, String>) -> Result<()> {
    if headers.len() > 50 {
        return Err(Error::invalid("headers", "At most 50 headers are possible."));
    }
    let mut seen = Vec::new();
    for (name, value) in headers {
        let small = name.to_ascii_lowercase();
        let letters = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        let wrong = if name.is_empty() || name.len() > 100 || !name.bytes().all(letters) {
            Some(format!("\"{name}\" is not a name for a header."))
        } else if NOT_FOR_PEOPLE.contains(&small.as_str()) {
            Some(format!("{name} is set by the web server itself."))
        } else if value.len() > 4000 || !value.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            Some(format!("The value of {name} may only hold plain letters, digits and signs."))
        } else if seen.contains(&small) {
            Some(format!("{name} is there twice."))
        } else {
            None
        };
        if let Some(wrong) = wrong {
            return Err(Error::invalid("headers", wrong));
        }
        seen.push(small);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_is_read_as_people_type_it() {
        for (typed, host) in [
            ("shop.com", "shop.com"),
            (" WWW.Shop.com. ", "www.shop.com"),
            ("xn--bcher-kva.example", "xn--bcher-kva.example"),
            ("a.b-c.d.co.uk", "a.b-c.d.co.uk"),
        ] {
            assert_eq!(read_host("host", typed).unwrap(), host);
        }
        let long = format!("{}.com", "a".repeat(64));
        for typed in [
            "",
            "shop",
            "*.shop.com",
            "https://shop.com",
            "shop.com/a",
            "shop.com:80",
            "10.0.0.1",
            "[::1]",
            "a..com",
            "-a.com",
            "a-.com",
            "{env.HOME}.com",
            "bücher.example",
            "a b.com",
            "a_b.com",
            &long,
        ] {
            assert!(read_host("host", typed).is_err(), "{typed}");
        }
    }

    #[test]
    fn a_star_stands_for_one_level_below_a_domain() {
        assert_eq!(read_name("host", " *.Shop.com. ").unwrap(), "*.shop.com");
        assert_eq!(read_name("host", "shop.com").unwrap(), "shop.com");
        for typed in ["*", "*.", "*.com", "*shop.com", "a.*.com", "*.*.shop.com", "*.10.0.0.1"] {
            assert!(read_name("host", typed).is_err(), "{typed}");
        }
        assert!(star_covers("*.shop.com", "a.shop.com"));
        for host in ["shop.com", "a.b.shop.com", "a.myshop.com"] {
            assert!(!star_covers("*.shop.com", host), "{host}");
        }
        assert!(!star_covers("shop.com", "a.shop.com"));
    }

    #[test]
    fn a_path_cannot_mean_something_else_to_the_web_server() {
        for path in ["/", "/blog", "/a/b-c.d/", "/~me_2"] {
            check_path(path).unwrap();
        }
        for path in ["", "blog", "/a*", "/{env.HOME}", "/a?b", "/a//b", "/../a", "/a b", "/%2e"] {
            assert!(check_path(path).is_err(), "{path}");
        }
    }

    #[test]
    fn headers_that_would_break_an_answer_are_refused() {
        let one = |name: &str, value: &str| BTreeMap::from([(name.to_owned(), value.to_owned())]);
        check_headers(&one("X-Frame-Options", "DENY")).unwrap();
        check_headers(&one("Content-Security-Policy", "default-src 'self'; img-src *")).unwrap();
        for (name, value) in [
            ("", "a"),
            ("A B", "a"),
            ("A:", "a"),
            ("Content-Length", "5"),
            ("connection", "close"),
            ("Set-Cookie", "a=b"),
            ("X", "a\r\nSet-Cookie: b"),
            ("X", "ä"),
        ] {
            assert!(check_headers(&one(name, value)).is_err(), "{name}: {value}");
        }
        let twice = BTreeMap::from([("X-A".into(), "1".into()), ("x-a".into(), "2".into())]);
        assert!(check_headers(&twice).is_err());
    }
}
