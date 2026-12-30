//! Places that Podnest sends messages to.

use async_trait::async_trait;
use podnest_core::Result;
use serde::Serialize;

automod::dir!("src/notifications");
crate::integration!(Notifications, Notifier);

#[async_trait]
pub trait Notifier: Send + Sync {
    /// Sends one message. `Ok` means that the provider accepted it.
    ///
    /// Shorten what is too long for the provider instead of failing, and escape the characters that
    /// its format treats specially: titles and texts can hold commit messages and log lines.
    async fn send(&self, notice: &Notice) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Notice {
    /// What happened, such as `deploy.failed`.
    pub event: String,
    pub level: Level,
    /// One line of plain text.
    pub title: String,
    /// Plain text. It can have several lines, or be empty.
    pub text: String,
    /// Short details to show as a list, such as the project's name.
    pub facts: Vec<Fact>,
    /// The page in the dashboard that shows more.
    pub url: Option<String>,
    pub at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fact {
    pub name: String,
    pub value: String,
}

/// How it should look, such as its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

/// A message for the tests of all notifiers. It holds characters that formats treat specially.
#[cfg(test)]
pub(crate) fn sample() -> Notice {
    Notice {
        event: "deploy.failed".into(),
        level: Level::Error,
        title: "my-shop did not deploy".into(),
        text: "Fix <cart> & \"checkout\"\nThe app never opened its port.".into(),
        facts: vec![Fact { name: "Branch".into(), value: "main".into() }],
        url: Some("https://deploy.example.com/deploys/dpl_1".into()),
        at_ms: 1_798_675_200_000,
    }
}
