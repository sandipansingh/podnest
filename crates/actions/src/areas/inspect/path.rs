use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};

const LONGEST: usize = 4096;
/// Linux allows no longer name.
const LONGEST_NAME: usize = 255;

/// A file or folder in a volume, such as `images/logo.png`. It cannot say anything else: no `..`,
/// no start at `/`. Links are checked by `engine`, which sees them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FilePath(String);

impl FilePath {
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = |message: &str| Err(Error::invalid("path", message));
        if text.is_empty() {
            return wrong("Choose a file or folder.");
        }
        if text.len() > LONGEST || text.split('/').any(|name| name.len() > LONGEST_NAME) {
            return wrong("The path is too long.");
        }
        if text.contains('\0') || text.split('/').any(|name| ["", ".", ".."].contains(&name)) {
            return wrong("Write the path from the top of the volume, such as images/logo.png.");
        }
        Ok(Self(text.to_owned()))
    }

    /// For a folder, where nothing means the top of the volume.
    pub fn folder(text: &str) -> Result<Option<Self>> {
        if text.is_empty() { Ok(None) } else { Self::parse(text).map(Some) }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The folder it is in, empty for the top, and its name.
    pub fn split(&self) -> (&str, &str) {
        self.0.rsplit_once('/').unwrap_or(("", &self.0))
    }
}

impl TryFrom<String> for FilePath {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<FilePath> for String {
    fn from(path: FilePath) -> Self {
        path.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_stays_below_the_top() {
        let long = "x".repeat(256);
        for wrong in [
            "",
            "/",
            "/etc/passwd",
            "..",
            "../x",
            "a/../b",
            "a/..",
            ".",
            "./a",
            "a//b",
            "a/",
            "a\0b",
            &long,
        ] {
            assert!(FilePath::parse(wrong).is_err(), "{wrong:?}");
            assert!(serde_json::from_value::<FilePath>(wrong.into()).is_err(), "{wrong:?}");
        }
        for right in ["a", "a/b", ".env", "..a", "a b/$(x)", "-rf", "a\nb", "ä/ö"] {
            assert_eq!(FilePath::parse(right).unwrap().as_str(), right);
        }
        assert_eq!(FilePath::parse("a/b/c").unwrap().split(), ("a/b", "c"));
        assert_eq!(FilePath::parse("a").unwrap().split(), ("", "a"));
        assert_eq!(FilePath::folder("").unwrap(), None);
        assert!(FilePath::folder("..").is_err());
    }
}
