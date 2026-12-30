//! Reading what a person filled in.

use podnest_core::{Error, Result, Secret};
use url::Url;

use crate::Settings;

pub(crate) trait Read {
    /// A required setting.
    fn need(&self, id: &str) -> Result<Secret>;

    fn optional(&self, id: &str) -> Option<Secret>;

    /// A required setting that is a web address. A private one is fine, because many people run the
    /// other program themselves.
    fn url(&self, id: &str) -> Result<Url>;
}

impl Read for Settings {
    fn need(&self, id: &str) -> Result<Secret> {
        self.optional(id).ok_or_else(|| Error::invalid(id, "This field is required."))
    }

    fn optional(&self, id: &str) -> Option<Secret> {
        self.get(id).cloned()
    }

    fn url(&self, id: &str) -> Result<Url> {
        Url::parse(self.need(id)?.expose().trim())
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .ok_or_else(|| {
                Error::invalid(
                    id,
                    "This must be a full address that starts with https:// or http://.",
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(url: &str) -> Settings {
        Settings::from([("url".into(), Secret::from(url))])
    }

    #[test]
    fn a_missing_setting_is_an_error_and_an_optional_one_is_not() {
        let error = settings("x").need("token").unwrap_err();
        assert!(matches!(error, Error::Invalid { field, .. } if field == "token"));
        assert!(settings("x").optional("token").is_none());
        assert_eq!(settings("x").need("url").unwrap().expose(), "x");
    }

    #[test]
    fn an_address_must_be_a_web_address() {
        assert_eq!(settings(" https://a.test/x ").url("url").unwrap().as_str(), "https://a.test/x");
        assert!(settings("http://10.0.0.5:3100").url("url").is_ok());
        for bad in ["a.test", "ftp://a.test", "file:///etc/passwd", "https://"] {
            let error = settings(bad).url("url").unwrap_err();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{bad}");
        }
    }
}
