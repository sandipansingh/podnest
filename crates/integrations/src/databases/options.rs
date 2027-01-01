//! The settings of a database's own program that a person may change, such as `max_connections`.

use std::collections::BTreeMap;

use podnest_core::{Error, Result};

/// The names as the program writes them in its configuration, with their values as text.
pub type Options = BTreeMap<String, String>;

const MOST: usize = 50;
const LONGEST_NAME: usize = 100;
const LONGEST_VALUE: usize = 1000;
/// Everyone who may see the database sees these settings, so none of them may hold a secret.
const SECRET: &[&str] = &["password", "passphrase", "secret", "conninfo", "masterauth"];

/// Names with one of these words that hold no secret, only rules about passwords.
const NOT_SECRET: &[&str] = &[
    "caching_sha2_password_digest_rounds",
    "default_password_lifetime",
    "disconnect_on_expired_password",
    "generated_random_password_length",
    "mysql_native_password",
    "mysql_native_password_proxy_users",
    "password_encryption",
    "sha256_password_proxy_users",
    "simple_password_check_digits",
    "simple_password_check_letters_same_case",
    "simple_password_check_minimal_length",
    "simple_password_check_other_characters",
    "strict_password_validation",
    "validate_password.check_user_name",
    "validate_password.length",
    "validate_password.mixed_case_count",
    "validate_password.number_count",
    "validate_password.policy",
    "validate_password.special_char_count",
];

/// The settings that Podnest needs for itself. With another value, the database would lose its data
/// or its password, or nobody would reach it any more. A name that ends with `*` stands for all that
/// begin like it.
pub struct Rules {
    pub kept: &'static [&'static str],
    /// Whether the program also takes the beginning of a name, such as `--por` for `--port`.
    pub takes_short_names: bool,
    /// Names that are allowed, although a kept name begins with them.
    pub whole: &'static [&'static str],
    /// What the program allows in front of every name.
    pub fronts: &'static [&'static str],
}

fn same(name: &str) -> String {
    name.to_ascii_lowercase().replace('-', "_")
}

/// Whether it says where files are.
fn is_place(name: &str) -> bool {
    // PostgreSQL looks for tables along this one.
    name != "search_path"
        && name.split(['_', '.']).any(|word| {
            ["dir", "dirs", "path", "directory", "directories"]
                .iter()
                .any(|end| word.ends_with(end))
        })
}

impl Rules {
    /// The name as `same` writes it, without what may be in front of every name.
    fn plain<'a>(&self, mut name: &'a str) -> &'a str {
        while let Some(rest) = self.fronts.iter().find_map(|front| name.strip_prefix(front)) {
            name = rest;
        }
        name
    }

    fn keeps(&self, name: &str) -> bool {
        let name = same(name);
        let name = self.plain(&name);
        if self.whole.contains(&name) {
            return false;
        }
        self.kept.iter().any(|kept| match kept.strip_suffix('*') {
            Some(start) => {
                name.starts_with(start) || self.takes_short_names && start.starts_with(name)
            }
            None => name == *kept || self.takes_short_names && kept.starts_with(name),
        })
    }

    pub fn check(&self, options: &Options) -> Result<()> {
        let wrong = |message: String| Err(Error::invalid("options", message));
        if options.len() > MOST {
            return wrong(format!("A database can have at most {MOST} settings of its own."));
        }
        let mut seen = Vec::new();
        for (name, value) in options {
            let plain = |c: char| c.is_ascii_alphanumeric() || "_-.".contains(c);
            if !name.starts_with(|c: char| c.is_ascii_alphabetic())
                || !name.ends_with(|c: char| c.is_ascii_alphanumeric())
                || name.len() > LONGEST_NAME
                || name.contains("..")
                || !name.chars().all(plain)
            {
                return wrong(format!("{name:?} is not the name of a setting."));
            }
            if value.trim().is_empty() || value.len() > LONGEST_VALUE {
                return wrong(format!("Give {name} a value of up to {LONGEST_VALUE} characters."));
            }
            if value.chars().any(char::is_control) {
                return wrong(format!("The value of {name} must be one line."));
            }
            let plain_name = same(name);
            if seen.contains(&plain_name) {
                return wrong(format!("{name} is there twice."));
            }
            if SECRET.iter().any(|secret| plain_name.contains(secret))
                && !NOT_SECRET.contains(&self.plain(&plain_name))
            {
                return wrong(format!(
                    "{name} can hold a secret, and everyone who may see this database sees its \
                     settings. So it cannot be set here."
                ));
            }
            if is_place(&plain_name) {
                return wrong(format!(
                    "{name} names a folder. Everything outside of the database's volume is lost with \
                     its next restart, so Podnest sets the folders itself."
                ));
            }
            if self.keeps(name) {
                return wrong(format!("Podnest sets {name} itself."));
            }
            seen.push(plain_name);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: Rules = Rules {
        kept: &["port", "ssl_*"],
        takes_short_names: true,
        whole: &[],
        fronts: &["loose_"],
    };

    fn check(name: &str, value: &str) -> Result<()> {
        RULES.check(&[(name.to_owned(), value.to_owned())].into())
    }

    #[test]
    fn what_podnest_needs_stays() {
        for name in
            ["port", "PORT", "por", "ssl_key", "ssl-key", "ssl", "loose-port", "loose_loose_port"]
        {
            let error = check(name, "1").unwrap_err();
            assert!(error.public_message().contains("Podnest sets"), "{name}: {error}");
        }
        for name in ["max_connections", "portable", "timescaledb.max_workers", "work-mem"] {
            check(name, "1").unwrap();
        }
    }

    /// Old apps cannot sign in to MySQL 8.4 without the first one.
    #[test]
    fn settings_about_passwords_that_hold_none_are_allowed() {
        for name in [
            "mysql-native-password",
            "mysql_native_password",
            "MYSQL_NATIVE_PASSWORD",
            "loose-mysql-native-password",
            "validate_password.policy",
            "loose-validate-password.length",
            "simple_password_check_digits",
        ] {
            check(name, "1").unwrap();
        }
    }

    #[test]
    fn a_setting_is_one_name_and_one_line() {
        for name in ["", "-x", "a b", "a=b", "a\nb", "a/b", "1a", "a.", "a..b", "a<b"] {
            assert!(check(name, "1").is_err(), "{name:?}");
        }
        for value in ["", " ", "a\nport 1", "a\0"] {
            assert!(check("work_mem", value).is_err(), "{value:?}");
        }
        for name in ["requirepass_password", "primary_conninfo", "masterauth"] {
            assert!(check(name, "1").unwrap_err().public_message().contains("secret"));
        }
        for name in ["my_password", "validate_password.secret", "mysql_native_password_x"] {
            assert!(check(name, "1").unwrap_err().public_message().contains("secret"), "{name}");
        }
        let twice = Options::from([("a_b".into(), "1".into()), ("A-b".into(), "2".into())]);
        assert!(RULES.check(&twice).is_err());
    }
}
