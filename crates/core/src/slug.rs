use crate::{Error, Result};

const LONGEST_SLUG: usize = 52;
const LONGEST_NAME: usize = 200;

/// Turns a name into a part of a web address: 1 to 52 of `a-z`, `0-9` and `-`.
///
/// `taken` says whether an address is in use. If so, a number is added.
pub fn slug(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut base = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c.to_ascii_lowercase());
        } else if !base.is_empty() && !base.ends_with('-') {
            base.push('-');
        }
    }
    let shorten = |length: usize| base[..base.len().min(length)].trim_end_matches('-');
    let first = match shorten(LONGEST_SLUG) {
        "" => "app",
        slug => slug,
    };
    if !taken(first) {
        return first.to_owned();
    }
    (2u64..)
        .map(|number| {
            let end = format!("-{number}");
            let start = first[..first.len().min(LONGEST_SLUG - end.len())].trim_end_matches('-');
            format!("{start}{end}")
        })
        .find(|slug| !taken(slug))
        .expect("numbers do not run out")
}

/// Checks a name a person typed, and removes spaces around it.
pub fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    let message = if name.is_empty() {
        "The name is empty."
    } else if name.chars().count() > LONGEST_NAME {
        "The name is longer than 200 characters."
    } else if name.chars().any(char::is_control) {
        "The name has a line break or another character that cannot be shown."
    } else {
        return Ok(name.to_owned());
    };
    Err(Error::invalid("name", message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_addresses() {
        assert_eq!(slug("My Shop!", |_| false), "my-shop");
        assert_eq!(slug("🎉🎉", |_| false), "app");
        assert_eq!(slug("My Shop", |s| s == "my-shop"), "my-shop-2");
        assert_eq!(slug("--a__b  c--", |_| false), "a-b-c");
        assert_eq!(slug("Café", |_| false), "caf");
        assert!(slug(&"a".repeat(200), |_| false).len() <= 52);
    }

    #[test]
    fn a_long_name_that_is_taken_still_fits() {
        let first = slug(&"a".repeat(200), |_| false);
        let second = slug(&"a".repeat(200), |s| s == first);
        assert!(second.len() <= 52 && second.ends_with("-2"), "{second}");
        // Cutting must not leave a dash at the end.
        let cut = slug(&format!("{} {}", "a".repeat(51), "b".repeat(10)), |_| false);
        assert_eq!(cut, "a".repeat(51));
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(clean_name("  My Shop 🎉 ").unwrap(), "My Shop 🎉");
        for bad in ["", "   ", "a\nb", &"a".repeat(201)] {
            assert_eq!(clean_name(bad).unwrap_err().code(), "invalid", "{bad:?}");
        }
        assert!(clean_name(&"é".repeat(200)).is_ok());
    }
}
