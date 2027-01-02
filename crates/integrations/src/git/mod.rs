//! Places that hold Git repositories. GitHub has its own code, because it works as an app there.

use std::collections::BTreeMap;

use async_trait::async_trait;
use http::HeaderMap;
use podnest_core::{Error, Result, Secret};
use reqwest::RequestBuilder;
use serde::Deserialize;

use crate::http::Http;

automod::dir!("src/git");

pub use commit_page::{commit_page, is_at_public_host, public_commit_page};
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

    /// The host's own ID of a repository. It stays when the repository is renamed, and another one
    /// that gets the same name later has another. `None` if the host has no such ID.
    async fn repo_id(&self, _repo: &str) -> Result<Option<String>> {
        Ok(None)
    }

    /// Reads a message that says it comes from this host.
    ///
    /// Anyone can send one, so check its signature or token before reading the body, in constant
    /// time, and refuse all messages if no hook secret is set. `None` means that the message is
    /// real but nothing should happen, such as for a deleted branch or a new comment.
    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>>;

    /// Shows a deploy's state next to its commit. Does nothing if the host cannot show it.
    async fn report(&self, status: &CommitStatus) -> Result<()>;

    /// Writes a comment on a pull request, or changes the one that it names, and returns its ID.
    /// `None` if the host cannot do this. A comment that a person deleted is `Error::NotFound`.
    async fn comment(&self, _comment: &Comment) -> Result<Option<String>> {
        Ok(None)
    }

    /// Shows where a pull request runs, in a place of its own beside the comment. Does nothing if the
    /// host has none. `Error::Invalid` if the account may not do it.
    async fn show_preview(&self, _preview: &ShownPreview) -> Result<()> {
        Ok(())
    }

    /// The name that a repository has now, so that Podnest can follow a renamed one. `number` is the
    /// host's own, and `told` is the name that a message gave. `None` if the host cannot say it.
    async fn current_name(&self, _number: &str, _told: &str) -> Result<Option<String>> {
        Ok(None)
    }

    /// Whether a pull request is open. `None` if the host cannot say it for certain. One that is not
    /// there, or that the account may not read, is an error and never a closed one.
    async fn pull_request(&self, _repo: &str, _number: u64) -> Result<Option<PullState>> {
        Ok(None)
    }

    /// Makes the host send its messages about a repository to `address`, signed with the connection's
    /// hook secret. One that already goes there is brought in order, so a second call does no harm.
    /// Only the hosts in `MAKES_HOOKS` can.
    async fn make_hook(&self, _repo: &str, _address: &str) -> Result<()> {
        Err(Error::conflict("Podnest can only create webhooks at GitLab, Gitea and Forgejo."))
    }

    /// The tests of a commit, without what Podnest itself told the host about it. Only GitHub can say
    /// it so far.
    async fn tests(&self, _repo: &str, _commit: &str) -> Result<Vec<CommitTest>> {
        Err(Error::conflict("Podnest can only read the tests of a commit at GitHub."))
    }

    /// Starts a workflow of the repository on the host's own machines, and returns where people can
    /// watch it. Only GitHub can.
    async fn start_workflow(&self, _start: &StartWorkflow) -> Result<String> {
        Err(only_github())
    }

    /// How a workflow ended, or `None` if it did not yet, or if the host cannot say. `url` is what
    /// `start_workflow` returned.
    async fn ended_workflow(&self, _repo: &str, _url: &str) -> Result<Option<WorkflowEnd>> {
        Ok(None)
    }

    /// Checks the signed token with which a running workflow says who it is. `audience` is what it
    /// must be made for. Whether it is the right repository is for the caller to check.
    async fn check_workflow(&self, _token: &Secret, _audience: &str) -> Result<Workflow> {
        Err(only_github())
    }

    /// `None` if Podnest cannot run this host's automatic jobs, such as GitHub Actions.
    fn jobs(&self) -> Option<&dyn JobHost> {
        None
    }
}

/// The providers whose `make_hook` works.
pub const MAKES_HOOKS: [&str; 3] = ["gitlab", "gitea", "forgejo"];

/// A webhook as GitLab and Gitea list it.
#[derive(serde::Deserialize)]
struct Hook {
    id: u64,
    #[serde(default)]
    url: String,
    /// Where Gitea has the address.
    #[serde(default)]
    config: BTreeMap<String, String>,
}

impl Hook {
    fn goes_to(&self, address: &str) -> bool {
        self.url == address || self.config.get("url").is_some_and(|url| url == address)
    }
}

/// A host can answer without end, and its answers are held in memory.
const MOST_HOOK_PAGES: u32 = 10;
/// For all pages together.
const MOST_HOOK_BYTES: usize = 2 * 1024 * 1024;

/// The webhooks of a repository. `ask` makes the request for a page. Only an empty one ends the list.
async fn hooks(http: &Http, ask: impl Fn(u32) -> Result<RequestBuilder>) -> Result<Vec<Hook>> {
    let (mut all, mut left) = (Vec::new(), MOST_HOOK_BYTES);
    for page in 1..=MOST_HOOK_PAGES {
        let body = http.up_to(http.send(ask(page)?).await?, left).await?;
        left -= body.len();
        let page: Vec<Hook> = serde_json::from_slice(&body)
            .map_err(|_| http.error("gave an answer that Podnest does not understand."))?;
        if page.is_empty() {
            return Ok(all);
        }
        all.extend(page);
    }
    Err(http.error("has too many webhooks for this repository. Delete some there first."))
}

fn no_hook_secret() -> Error {
    Error::invalid("hook_secret", "Set a hook secret first. Messages without are refused.")
}

fn only_github() -> Error {
    Error::conflict("Only GitHub can build an app.")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartWorkflow {
    pub repo: String,
    pub branch: String,
    /// The name of the file in `.github/workflows`.
    pub file: String,
    pub inputs: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowEnd {
    /// It got no machine, so none of its steps ran.
    NotStarted,
    Canceled,
    /// It ran, well or not.
    Ran,
}

/// Who a running workflow is, as GitHub signed it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Workflow {
    pub repository: String,
    /// What it was started for, such as `refs/heads/main`.
    pub r#ref: String,
    /// The file with the workflow, such as `acme/shop/.github/workflows/podnest.yml@refs/heads/main`.
    pub workflow_ref: String,
    /// `workflow_dispatch` if it was started by a person or a program.
    pub event_name: String,
    /// Where people can watch it.
    #[serde(skip)]
    pub url: String,
}

/// A Git host whose jobs can run on own machines. A program there, the runner, asks the host for
/// work, and the host picks the job. So nobody can say which of the waiting jobs a runner gets.
#[async_trait]
pub trait JobHost: Send + Sync {
    /// The jobs of a repository that wait for a machine.
    async fn waiting(&self, repo: &str) -> Result<Vec<WaitingJob>>;

    async fn runners(&self, repo: &str) -> Result<Vec<Runner>>;

    /// Announces a runner that gets one job and is then forgotten by the host.
    async fn add_runner(&self, repo: &str, name: &str, labels: &[String]) -> Result<NewRunner>;

    /// Removing a missing one is fine. It fails while the runner works on a job.
    async fn remove_runner(&self, repo: &str, id: u64) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingJob {
    pub id: u64,
    /// A runner needs all of these to get the job.
    pub labels: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Runner {
    pub id: u64,
    pub name: String,
    /// It works on a job.
    pub busy: bool,
}

#[derive(Debug)]
pub struct NewRunner {
    pub id: u64,
    /// Lets the runner's program sign in, once.
    pub config: Secret,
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
    /// Who opened it, by the name the host shows. Empty if the message does not say it.
    pub author: Option<String>,
    /// The repository with the change. Empty if it was deleted.
    pub from_repo: Option<String>,
    /// When it changed last, by the host's clock, in milliseconds. Messages can arrive in the wrong
    /// order.
    pub changed_at: Option<i64>,
    /// The names of all its labels. `None` if the host does not tell them.
    pub labels: Option<Vec<String>>,
    /// Whether the message is only about its labels, so that there is nothing new to build.
    pub relabeled: bool,
    /// The main branch of the repository. `None` if the message does not say it.
    pub main: Option<String>,
}

/// A label of a pull request.
#[derive(Deserialize)]
struct LabelAnswer {
    // GitLab calls it a title.
    #[serde(alias = "title")]
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PullState {
    pub open: bool,
    /// As in [`PullRequest`]. Without it, nobody knows whether a message is newer.
    pub changed_at: i64,
}

/// What a host answers about one pull request.
#[derive(Deserialize)]
struct PullAnswer {
    state: String,
    #[serde(alias = "updated_on")]
    updated_at: Option<String>,
}

impl PullAnswer {
    /// `None` for a state that no host has today, or while it is being merged.
    fn read(&self) -> Option<PullState> {
        let open = match self.state.to_ascii_lowercase().as_str() {
            "open" | "opened" => true,
            "closed" | "merged" | "declined" | "superseded" => false,
            _ => return None,
        };
        Some(PullState { open, changed_at: moment(self.updated_at.as_deref())? })
    }
}

/// A repository, as GitHub, Gitea and Bitbucket describe it.
#[derive(Deserialize)]
struct NamedRepo {
    full_name: String,
}

/// The repository that a message is about: its number at the host, which stays when it is renamed, and
/// its name. Only for a message that `GitHost::read_hook` found to be real. `None` if this host does
/// not say it.
pub fn repo_of(provider: &str, body: &[u8]) -> Option<(String, String)> {
    let (number, name) = match provider {
        "github" | "gitea" | "forgejo" => ("/repository/id", "/repository/full_name"),
        "gitlab" => ("/project/id", "/project/path_with_namespace"),
        "bitbucket" => ("/repository/uuid", "/repository/full_name"),
        _ => return None,
    };
    let body: serde_json::Value = serde_json::from_slice(body).ok()?;
    let number = body.pointer(number)?;
    let number = number.as_str().map(str::to_owned).or_else(|| Some(number.as_u64()?.to_string()));
    Some((number?, body.pointer(name)?.as_str()?.to_owned()))
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The time in a message, in milliseconds. Older versions of GitLab write it in their own way.
fn moment(text: Option<&str>) -> Option<i64> {
    let text = text?;
    let iso = chrono::DateTime::parse_from_rfc3339(text).map(|time| time.timestamp_millis());
    let own = || chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S UTC");
    iso.or_else(|_| own().map(|time| time.and_utc().timestamp_millis())).ok()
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub repo: String,
    pub pull_request: u64,
    /// The one to change. Empty for a new one.
    pub id: Option<String>,
    /// Markdown.
    pub text: String,
}

/// Where a pull request runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownPreview {
    pub repo: String,
    /// Never changes, and no other preview has it.
    pub id: String,
    /// What people read as the name of the place, such as `Preview of shop/web`.
    pub place: String,
    /// `None` if it is gone.
    pub live: Option<LivePreview>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePreview {
    pub commit: String,
    pub url: String,
    /// Where people with an account at Podnest can read more.
    pub log: Option<String>,
}

/// What a host answers after it wrote a comment.
#[derive(Deserialize)]
struct Written {
    id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitState {
    Pending,
    Success,
    Failed,
}

/// A test, or anything else that looks at a commit, such as a check for the code's style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitTest {
    pub name: String,
    pub state: TestState,
    /// Where people can read more. Always `https`, or `http` at an own server.
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestState {
    Running,
    Passed,
    Failed,
    /// It ended without looking at the commit.
    Skipped,
}

/// The start of the name under which Podnest shows its deploys next to a commit.
pub const OWN_STATUS: &str = "podnest/";

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;

    /// Writes a comment on pull request 7 of this host, and changes it. Both places are a method and
    /// a path, and both bodies are what must arrive there.
    pub async fn comments(
        git: &dyn GitHost,
        server: &MockServer,
        repo: &str,
        [new, change]: [((&str, String), Value); 2],
    ) {
        for ((how, place), body) in [new, change.clone()] {
            let mock = Mock::given(method(how)).and(path(place)).and(body_json(body));
            let answer = ResponseTemplate::new(200).set_body_json(json!({ "id": 11 }));
            mock.respond_with(answer).up_to_n_times(1).expect(1).mount(server).await;
        }
        let comment =
            Comment { repo: repo.into(), pull_request: 7, id: None, text: "Ready".into() };
        let id = git.comment(&comment).await.unwrap();
        assert_eq!(id.as_deref(), Some("11"));
        let comment = Comment { id, text: "Removed".into(), ..comment };
        assert_eq!(git.comment(&comment).await.unwrap().as_deref(), Some("11"));

        // A person deleted it.
        let ((how, place), _) = change;
        let gone = Mock::given(method(how)).and(path(place));
        gone.respond_with(ResponseTemplate::new(404)).mount(server).await;
        assert!(matches!(git.comment(&comment).await, Err(Error::NotFound { .. })));
    }

    /// Asks this host about pull request 7. `open` and `closed` are its own words for them.
    /// Asks for the name of repository 42, which is at `place`.
    pub async fn current_name(git: &dyn GitHost, server: &MockServer, place: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(place))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(server)
            .await;
        let name = git.current_name("42", "acme/store").await.unwrap();
        assert_eq!(name.as_deref(), Some("acme/store"));
        // A number is only a number, and never another part of the address.
        for odd in ["", "42/../7", "acme", "-1"] {
            assert_eq!(git.current_name(odd, "acme/store").await.unwrap(), None, "{odd}");
        }
    }

    pub async fn pulls(
        git: &dyn GitHost,
        server: &MockServer,
        repo: &str,
        place: &str,
        [open, closed]: [&str; 2],
        when: &str,
    ) {
        let time = "2026-12-31T00:00:01Z";
        let changed_at = 1_798_675_201_000;
        for (answer, expected) in [
            (json!({ "state": open, when: time }), Some(PullState { open: true, changed_at })),
            (json!({ "state": closed, when: time }), Some(PullState { open: false, changed_at })),
            (json!({ "state": closed }), None),
            (json!({ "state": "locked", when: time }), None),
        ] {
            let mock = Mock::given(method("GET")).and(path(place));
            let answer = ResponseTemplate::new(200).set_body_json(answer);
            mock.respond_with(answer).up_to_n_times(1).expect(1).mount(server).await;
            assert_eq!(git.pull_request(repo, 7).await.unwrap(), expected);
        }
        for status in [404, 403, 500] {
            let mock = Mock::given(method("GET")).and(path(place));
            let answer = ResponseTemplate::new(status).set_body_json(json!({ "state": closed }));
            mock.respond_with(answer).up_to_n_times(1).expect(1).mount(server).await;
            assert!(git.pull_request(repo, 7).await.is_err(), "{status}");
        }
    }

    #[test]
    fn a_message_names_the_number_of_its_repository() {
        let plain =
            json!({ "repository": { "id": 42, "uuid": "{a-b}", "full_name": "acme/shop" } });
        let lab = json!({ "project": { "id": 42, "path_with_namespace": "acme/shop" } });
        for (provider, body, number) in [
            ("github", &plain, Some("42")),
            ("gitea", &plain, Some("42")),
            ("forgejo", &plain, Some("42")),
            ("bitbucket", &plain, Some("{a-b}")),
            ("gitlab", &lab, Some("42")),
            ("gitlab", &plain, None),
            ("azure_devops", &plain, None),
            ("plain", &plain, None),
        ] {
            let found = repo_of(provider, body.to_string().as_bytes());
            let wanted = number.map(|number| (number.to_owned(), "acme/shop".to_owned()));
            assert_eq!(found, wanted, "{provider}");
        }
        assert_eq!(repo_of("github", b"{"), None);
    }

    #[test]
    fn every_way_to_write_a_time_is_read() {
        for text in [
            "2026-12-31T00:00:01Z",
            "2026-12-31T00:00:01.0000000Z",
            "2026-12-31T05:30:01.000000+05:30",
            "2026-12-31 00:00:01 UTC",
        ] {
            assert_eq!(moment(Some(text)), Some(1_798_675_201_000), "{text}");
        }
        assert_eq!((moment(Some("yesterday")), moment(None)), (None, None));
    }
}
