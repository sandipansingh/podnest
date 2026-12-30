use std::net::IpAddr;

use podnest_core::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorKind {
    Person,
    ApiKey,
    /// An AI, through the MCP server. Risky changes wait until a person approves them.
    Mcp,
    /// Podnest itself, such as a scheduled job. It may do everything.
    System,
}

/// Who asks for a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    pub kind: ActorKind,
    /// The user's ID for a person, the key's ID for `ApiKey` and `Mcp`, and the name of the part of
    /// Podnest for `System`.
    pub id: String,
    pub ip: Option<IpAddr>,
}

impl Actor {
    pub fn person(user_id: impl Into<String>, ip: Option<IpAddr>) -> Self {
        Self { kind: ActorKind::Person, id: user_id.into(), ip }
    }

    pub fn system(part: impl Into<String>) -> Self {
        Self { kind: ActorKind::System, id: part.into(), ip: None }
    }
}

impl ActorKind {
    /// How it is written in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::ApiKey => "api_key",
            Self::Mcp => "mcp",
            Self::System => "system",
        }
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        [Self::Person, Self::ApiKey, Self::Mcp, Self::System]
            .into_iter()
            .find(|kind| kind.as_str() == text)
            .ok_or_else(|| Error::Internal(anyhow::anyhow!("unknown kind of actor: {text}")))
    }
}
