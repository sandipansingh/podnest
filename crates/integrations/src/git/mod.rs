//! Places that hold Git repositories. GitHub has its own code, because it works as an app there.

use async_trait::async_trait;
use http::HeaderMap;
use podnest_core::{Result, Secret};

automod::dir!("src/git");

pub use github::{NewApp, finish_app};

crate::integration!(Git, GitHost);

#[async_trait]
pub trait GitHost: Send + Sync {
    /// Every repository this account can read, also when there are several pages of them.
    async fn repos(&self) -> Result<Vec<Repo>>;

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>>;

    /// An `https` address to clone from, with the sign-in details in it. It can be short-lived, so
    /// ask for a new one before each clone.
    async fn clone_url(&self, repo: &str) -> Result<Secret>;

    /// Reads a message that says it comes from this host.
    ///
    /// Anyone can send one, so check its signature or token before reading the body, in constant
    /// time, and refuse all messages if no hook secret is set. `None` means that the message is
    /// real but nothing should happen, such as for a deleted branch or a new comment.
    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>>;

    /// Shows a deploy's state next to its commit. Does nothing if the host cannot show it.
    async fn report(&self, status: &CommitStatus) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// The host's full name for it, such as `acme/shop`. The other calls take this.
    pub name: String,
    /// Empty if the repository has no commit yet.
    pub default_branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub commit: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookEvent {
    Push(Push),
    PullRequest(PullRequest),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Push {
    pub repo: String,
    pub target: PushTarget,
    pub commit: String,
    pub message: Option<String>,
    pub author: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushTarget {
    Branch(String),
    Tag(String),
}

/// Called a merge request on some hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    pub repo: String,
    pub number: u64,
    pub title: String,
    /// The branch with the change, and its newest commit.
    pub branch: String,
    pub commit: String,
    /// The branch it should be merged into.
    pub into: String,
    /// Whether the change comes from another repository. Those are never built by themselves.
    pub from_fork: bool,
    /// False once it is merged or closed.
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitStatus {
    pub repo: String,
    pub commit: String,
    /// Keeps the states of several apps in one repository apart, such as `podnest/my-shop`.
    pub context: String,
    pub state: CommitState,
    pub description: String,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitState {
    Pending,
    Success,
    Failed,
}
