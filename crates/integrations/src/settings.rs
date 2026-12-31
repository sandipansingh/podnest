//! Reading what a person filled in.

use std::{
    collections::{BTreeMap, btree_map},
    ops::{Deref, DerefMut},
};

use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use url::Url;

use crate::network::Reach;

/// What a person filled in, by the field's id. Use it like the map that it holds.
///
/// It also carries what its owner may reach, so that a provider cannot forget to ask. `open_with`
/// sets that. It is never read from what was saved.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "BTreeMap<String, Secret>")]
pub struct Settings {
    values: BTreeMap<String, Secret>,
    pub(crate) reach: Reach,
}

impl Settings {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Deref for Settings {
    type Target = BTreeMap<String, Secret>;

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl DerefMut for Settings {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.values
    }
}

impl From<BTreeMap<String, Secret>> for Settings {
    fn from(values: BTreeMap<String, Secret>) -> Self {
        Self { values, reach: Reach::default() }
    }
}

impl<const N: usize> From<[(String, Secret); N]> for Settings {
    fn from(values: [(String, Secret); N]) -> Self {
        BTreeMap::from(values).into()
    }
}

impl FromIterator<(String, Secret)> for Settings {
    fn from_iter<I: IntoIterator<Item = (String, Secret)>>(values: I) -> Self {
        BTreeMap::from_iter(values).into()
    }
}

impl IntoIterator for Settings {
    type Item = (String, Secret);
    type IntoIter = btree_map::IntoIter<String, Secret>;

    fn into_iter(self) -> Self::IntoIter {
        self.values.into_iter()
    }
}

pub(crate) trait Read {
    /// A required setting.
    fn need(&self, id: &str) -> Result<Secret>;

    fn optional(&self, id: &str) -> Option<Secret>;

    /// A required setting that is a web address. Whether Podnest may go there is checked when it
    /// connects, because only then is it known where the name points.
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
impl Settings {
    /// As in the real program: this machine is refused, and `first_team` is what `open_with` got.
    pub(crate) fn real(mut self, first_team: bool) -> Self {
        self.reach = Reach::real(first_team);
        self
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
    fn saved_settings_cannot_say_what_they_may_reach() {
        let saved = r#"{"url":"https://a.test","first_team":"true","reach":"all"}"#;
        let settings: Settings = serde_json::from_str(saved).unwrap();
        assert_eq!(settings.len(), 3);
        let settings = settings.real(false);
        assert!(!settings.clone().reach.first_team);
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
