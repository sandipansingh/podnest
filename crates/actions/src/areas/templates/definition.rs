//! One template, as the converter in `templates/converter` writes it. `templates/README.md` says
//! what each field means.

use podnest_core::{OrInternal, Result};
use serde::{Deserialize, Serialize};

use super::own::TEAM;

/// What the column `templates.definition` holds, as JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Definition {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub docs: Option<String>,
    pub version: String,
    pub source: Origin,
    /// Power over the server that it asks for.
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub variables: Vec<Variable>,
    #[serde(default)]
    pub web: Vec<WebPort>,
    #[serde(default)]
    pub files: Vec<File>,
    /// The text of its Compose file.
    pub compose: String,
    /// How much memory all its containers used in the last start test.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uses_mb: Option<u64>,
    /// Only a team's own templates set these two. `None` means the usual ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
}

impl Definition {
    pub fn read(definition: &str) -> Result<Self> {
        serde_json::from_str(definition).internal()
    }

    /// Whether a team wrote it. Nobody else tested it.
    pub fn is_own(&self) -> bool {
        self.source.collection == TEAM
    }

    /// Whether this variable reaches a container, by itself or inside another one.
    pub fn uses(&self, name: &str) -> bool {
        let has = |text: &str, name: &str| {
            text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| word == name)
        };
        let mut names = vec![name];
        let mut at = 0;
        while let Some(name) = names.get(at).copied() {
            if has(&self.compose, name) || self.files.iter().any(|file| has(&file.content, name)) {
                return true;
            }
            for variable in &self.variables {
                let holds = variable.value.as_ref().is_some_and(|value| has(value, name));
                if holds && !names.contains(&&*variable.name) {
                    names.push(&variable.name);
                }
            }
            at += 1;
        }
        false
    }

    /// Whether it puts its address in links, sign-ins or the like.
    pub fn uses_address(&self) -> bool {
        self.web.iter().any(|web| self.keeps_address(web))
    }

    pub(super) fn keeps_address(&self, web: &WebPort) -> bool {
        let is_made = |v: &Variable| v.name == web.domain && v.make == Some(Make::Domain);
        self.variables.iter().any(is_made) && self.uses(&web.domain)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub collection: String,
    pub path: String,
    pub commit: String,
    pub license: String,
}

impl Origin {
    /// Where a person can read the original.
    pub fn address(&self) -> String {
        let repo =
            if self.collection == "coolify" { "coollabsio/coolify" } else { "Dokploy/templates" };
        format!("https://github.com/{repo}/tree/{}/{}", self.commit, self.path)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPort {
    pub service: String,
    pub port: u16,
    /// The variable that holds its address.
    pub domain: String,
    #[serde(default = "root")]
    pub path: String,
    /// Whether the service does not get the `path` in front of what visitors ask for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub strip: bool,
}

fn root() -> String {
    "/".to_owned()
}

/// A file that is mounted into a container. `path` starts below `./files/`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Make {
    Domain,
    Password,
    String,
    Symbols,
    Lowercase,
    Base64,
    Hex,
    Uuid,
    Username,
    Email,
    Port,
    Timestamp,
    Jwt,
    Input,
}

/// A value of the env file. It has a `make`, or a `value` that may point at other variables.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Variable {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub make: Option<Make>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// For a `jwt`: the variable that it is signed with, its role, and the variable with its content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    /// For a `timestamp`: `s` or `ms`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

impl Variable {
    /// Whether a person may fill it in.
    pub fn is_input(&self) -> bool {
        self.make == Some(Make::Input)
    }

    /// Whether its value should be hidden while it is typed. Only the name can tell.
    pub fn looks_secret(&self) -> bool {
        let name = self.name.to_uppercase();
        [
            "PASSWORD",
            "PASSWD",
            "PASS",
            "SECRET",
            "TOKEN",
            "API_KEY",
            "PRIVATE_KEY",
            "ACCESS_KEY",
            "LICENSE_KEY",
        ]
        .iter()
        .any(|part| name.ends_with(part) || name.contains(&format!("{part}_")))
    }
}
