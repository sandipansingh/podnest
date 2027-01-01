//! Gitea, through its API v1 and its webhooks:
//! <https://docs.gitea.com/api/>, <https://docs.gitea.com/usage/repository/webhooks>
//!
//! Forgejo started as a copy of Gitea and still speaks the same, so `forgejo.rs` uses this too.

use async_trait::async_trait;
use http::HeaderMap;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::json;
use url::Url;

use super::LabelAnswer;
use super::hooks;
use super::no_hook_secret;
use super::{
    Branch, Comment, CommitState, CommitStatus, GitHost, HookEvent, NamedRepo, PullAnswer,
    PullRequest, PullState, Push, PushTarget, Repo, Written, is_number, moment,
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, set_login},
    settings::Read,
    signature,
};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "gitea",
        name: "Gitea",
        label: Label::Experimental,
        fields: &[
            Field::text("url", "Address", "Where it runs, such as https://gitea.example.com."),
            Field::secret(
                "token",
                "Access token",
                "Create one in Gitea under Settings, Applications. It needs to read your user and \
                 to read and write repositories. For comments about previews, also to write issues.",
            ),
            Field::secret(
                "hook_secret",
                "Hook secret",
                "Needed to deploy on a push. Enter the same text as the Secret of the webhook in \
                 Gitea, which sends JSON for push and pull request events.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Gitea::new("Gitea", "gitea", settings)?)),
    }
}

pub(super) struct Gitea {
    http: Http,
    url: Url,
    token: Secret,
    hook_secret: Option<Secret>,
    /// The part of the webhook headers' names that says who sends, such as `gitea`.
    sender: &'static str,
}

impl Gitea {
    pub(super) fn new(
        name: &'static str,
        sender: &'static str,
        settings: Settings,
    ) -> Result<Self> {
        Ok(Self {
            http: Http::new(name, &settings)?,
            url: settings.url("url")?,
            token: settings.need("token")?,
            hook_secret: settings.optional("hook_secret"),
            sender,
        })
    }
}

/// How many are asked for at once. A server may be set to send fewer.
const PAGE: &str = "50";

#[derive(Deserialize)]
struct RepoAnswer {
    full_name: String,
    default_branch: Option<String>,
    #[serde(default)]
    empty: bool,
}

#[derive(Deserialize)]
struct BranchAnswer {
    name: String,
    commit: CommitAnswer,
}

#[derive(Deserialize)]
struct CommitAnswer {
    id: String,
}

#[derive(Deserialize)]
struct PushMessage {
    r#ref: String,
    after: String,
    repository: Named,
    head_commit: Option<HeadCommit>,
}

#[derive(Deserialize)]
struct Named {
    full_name: String,
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct HeadCommit {
    message: Option<String>,
    author: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    name: Option<String>,
}

#[derive(Deserialize)]
struct PullRequestMessage {
    action: String,
    number: u64,
    pull_request: PullRequestAnswer,
    repository: Named,
    changes: Option<Changes>,
}

/// What was edited. Both are the branch to merge into, and older versions say only the first.
#[derive(Deserialize)]
struct Changes {
    r#ref: Option<IgnoredAny>,
    base: Option<IgnoredAny>,
}

#[derive(Deserialize)]
struct PullRequestAnswer {
    title: String,
    state: String,
    head: End,
    base: End,
    user: Option<User>,
    updated_at: Option<String>,
    // It can also be null.
    labels: Option<Vec<LabelAnswer>>,
}

#[derive(Deserialize)]
struct User {
    login: String,
}

#[derive(Deserialize)]
struct End {
    r#ref: String,
    sha: String,
    repo: Option<Named>,
}

fn is_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn unclear() -> Error {
    Error::invalid("body", "This message is not a push or a pull request.")
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|_| unclear())
}

fn split(repo: &str) -> Result<(&str, &str)> {
    let plain = |part: &str| !matches!(part, "" | "." | "..") && !part.contains('/');
    repo.split_once('/')
        .filter(|(owner, name)| plain(owner) && plain(name))
        .ok_or_else(|| Error::not_found("repository"))
}

fn push(body: &[u8]) -> Result<Option<HookEvent>> {
    let message: PushMessage = read(body)?;
    if !is_commit(&message.after) {
        return Err(unclear());
    }
    // Only zeros mean that it was deleted.
    if message.after.bytes().all(|b| b == b'0') {
        return Ok(None);
    }
    let target = if let Some(branch) = message.r#ref.strip_prefix("refs/heads/") {
        PushTarget::Branch(branch.to_owned())
    } else if let Some(tag) = message.r#ref.strip_prefix("refs/tags/") {
        PushTarget::Tag(tag.to_owned())
    } else {
        return Ok(None);
    };
    let (text, author) = message.head_commit.map_or((None, None), |commit| {
        (commit.message, commit.author.and_then(|author| author.name))
    });
    Ok(Some(HookEvent::Push(Push {
        repo: message.repository.full_name,
        target,
        commit: message.after,
        message: text,
        author,
    })))
}

fn pull_request(body: &[u8]) -> Result<Option<HookEvent>> {
    let message: PullRequestMessage = read(body)?;
    let counts = match message.action.as_str() {
        "opened" | "reopened" | "synchronized" | "closed" => true,
        "edited" => message.changes.is_some_and(|it| it.r#ref.is_some() || it.base.is_some()),
        "label_updated" | "label_cleared" => true,
        // Such as a new reviewer. It changes nothing that is built.
        _ => false,
    };
    if !counts {
        return Ok(None);
    }
    let relabeled = matches!(message.action.as_str(), "label_updated" | "label_cleared");
    let PullRequestAnswer { title, state, head, base, user, updated_at, labels } =
        message.pull_request;
    if !is_commit(&head.sha) {
        return Err(unclear());
    }
    let Named { full_name: repo, default_branch: main } = message.repository;
    // One made with `git push` alone (Gitea calls it AGit) seems to come from the repository
    // itself, but anyone who can read it may send one.
    let from_repo = head.repo.map(|head| head.full_name);
    let from_fork = head.r#ref.starts_with("refs/") || from_repo.as_ref() != Some(&repo);
    Ok(Some(HookEvent::PullRequest(PullRequest {
        repo,
        number: message.number,
        title,
        branch: head.r#ref,
        commit: head.sha,
        into: base.r#ref,
        from_fork,
        open: state == "open",
        author: user.map(|user| user.login),
        from_repo,
        changed_at: moment(updated_at.as_deref()),
        labels: Some(labels.unwrap_or_default().into_iter().map(|label| label.name).collect()),
        relabeled,
        main,
    })))
}

impl Gitea {
    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.url, ["api", "v1"].into_iter().chain(path.iter().copied()))?;
        let token = format!("token {}", self.token.expose());
        Ok(self.http.request(method, url).header("authorization", token))
    }

    /// Every item of a list. Only an empty page says that there is no more.
    async fn all<T: DeserializeOwned>(&self, path: &[&str]) -> Result<Vec<T>> {
        let mut all = Vec::new();
        // The end is a guard against a server that ignores the page number.
        for page in 1..=1000 {
            let request = self
                .request(Method::GET, path)?
                .query(&[("page", page.to_string()), ("limit", PAGE.into())]);
            let items: Vec<T> = self.http.json(request).await?;
            if items.is_empty() {
                break;
            }
            all.extend(items);
            self.http.check_shown(page, all.len())?;
        }
        Ok(all)
    }
}

#[derive(Deserialize)]
struct RepoId {
    id: u64,
}

#[async_trait]
impl GitHost for Gitea {
    async fn repos(&self) -> Result<Vec<Repo>> {
        let repos: Vec<RepoAnswer> = self.all(&["user", "repos"]).await?;
        Ok(repos
            .into_iter()
            .map(|repo| Repo {
                name: repo.full_name,
                default_branch: repo.default_branch.filter(|b| !repo.empty && !b.is_empty()),
            })
            .collect())
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>> {
        let (owner, name) = split(repo)?;
        let branches: Vec<BranchAnswer> = match self.all(&["repos", owner, name, "branches"]).await
        {
            Err(Error::NotFound { .. }) => return Err(Error::not_found("repository")),
            answer => answer?,
        };
        Ok(branches.into_iter().map(|b| Branch { name: b.name, commit: b.commit.id }).collect())
    }

    async fn clone_url(&self, repo: &str) -> Result<Secret> {
        let (owner, name) = split(repo)?;
        let mut url = join(&self.url, [owner, &format!("{name}.git")])?;
        // With a token as the password, the name does not matter.
        set_login(&mut url, "git", &self.token)?;
        Ok(Secret::from(String::from(url)))
    }

    async fn repo_id(&self, repo: &str) -> Result<Option<String>> {
        let (owner, name) = split(repo)?;
        let request = self.request(Method::GET, &["repos", owner, name])?;
        Ok(Some(self.http.json::<RepoId>(request).await?.id.to_string()))
    }

    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>> {
        let secret = self.hook_secret.as_ref().ok_or_else(no_hook_secret)?;
        let header = |name: &str| {
            headers.get(format!("x-{}-{name}", self.sender)).and_then(|value| value.to_str().ok())
        };
        // Gitea sends the hex alone, without `sha256=` in front.
        let signed = header("signature")
            .is_some_and(|hex| signature::is_signed(secret, body, &format!("sha256={hex}")));
        if !signed {
            return Err(Error::invalid("signature", "The signature of this message is wrong."));
        }
        match header("event") {
            Some("push") => push(body),
            Some("pull_request") => pull_request(body),
            _ => Ok(None),
        }
    }

    async fn make_hook(&self, repo: &str, address: &str) -> Result<()> {
        let secret = self.hook_secret.as_ref().ok_or_else(no_hook_secret)?;
        let (owner, name) = split(repo)?;
        let ask = |page: u32| {
            let request = self.request(Method::GET, &["repos", owner, name, "hooks"])?;
            Ok(request.query(&[("page", page.to_string()), ("limit", PAGE.into())]))
        };
        let hooks = hooks(&self.http, ask).await?;
        let body = json!({
            // Forgejo takes this too, and sends the headers of both.
            "type": "gitea",
            "active": true,
            "events": ["push", "pull_request"],
            "config": { "url": address, "content_type": "json", "secret": secret.expose() },
        });
        let request = self.request(Method::POST, &["repos", owner, name, "hooks"])?;
        self.http.send(request.json(&body)).await?;
        // Older servers ignore a new secret when a webhook is changed, so a new one takes its place.
        for hook in hooks.iter().filter(|hook| hook.goes_to(address)) {
            let id = hook.id.to_string();
            let request = self.request(Method::DELETE, &["repos", owner, name, "hooks", &id])?;
            self.http.send(request).await?;
        }
        Ok(())
    }

    async fn report(&self, status: &CommitStatus) -> Result<()> {
        let (owner, name) = split(&status.repo)?;
        let state = match status.state {
            CommitState::Pending => "pending",
            CommitState::Success => "success",
            CommitState::Failed => "failure",
        };
        let mut body = json!({
            "state": state,
            "context": status.context,
            "description": status.description,
        });
        if let Some(url) = &status.url {
            body["target_url"] = json!(url);
        }
        let path = ["repos", owner, name, "statuses", &status.commit];
        self.http.send(self.request(Method::POST, &path)?.json(&body)).await.map(drop)
    }

    async fn current_name(&self, number: &str, _told: &str) -> Result<Option<String>> {
        if !is_number(number) {
            return Ok(None);
        }
        let request = self.request(Method::GET, &["repositories", number])?;
        Ok(Some(self.http.json::<NamedRepo>(request).await?.full_name))
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<Option<PullState>> {
        let (owner, name) = split(repo)?;
        let path = ["repos", owner, name, "pulls", &number.to_string()];
        let request = self.request(Method::GET, &path)?;
        Ok(self.http.json::<PullAnswer>(request).await?.read())
    }

    async fn comment(&self, comment: &Comment) -> Result<Option<String>> {
        let (owner, name) = split(&comment.repo)?;
        // A pull request is an issue too.
        let number = comment.pull_request.to_string();
        let request = match &comment.id {
            Some(id) => {
                let path = ["repos", owner, name, "issues", "comments", id];
                self.request(Method::PATCH, &path)?
            }
            None => {
                let path = ["repos", owner, name, "issues", &number, "comments"];
                self.request(Method::POST, &path)?
            }
        };
        let written: Written =
            self.http.json(request.json(&json!({ "body": comment.text }))).await?;
        Ok(Some(written.id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::git::tests::{comments, pulls};
    use crate::{open, signature::sign};

    const MAIN: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
    const NEXT: &str = "d049f6c27a2244e12041955e262a404c7faba355";

    fn gitea(address: &str) -> Box<dyn GitHost> {
        let settings = Settings::from([
            ("url".into(), Secret::from(address)),
            ("token".into(), Secret::from("hunter2")),
            ("hook_secret".into(), Secret::from("s3cret")),
        ]);
        open("gitea", settings).unwrap()
    }

    #[tokio::test]
    async fn a_list_of_short_items_has_an_end() {
        let server = MockServer::start().await;
        let page = vec![json!({ "full_name": "" }); 20_000];
        let answer = ResponseTemplate::new(200).set_body_json(page);
        Mock::given(path("/api/v1/user/repos")).respond_with(answer).mount(&server).await;
        let error = gitea(&server.uri()).repos().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn the_name_that_a_repository_has_now_is_asked_for() {
        let server = MockServer::start().await;
        let body = serde_json::json!({ "id": 42, "full_name": "acme/store" });
        let place = "/api/v1/repositories/42";
        crate::git::tests::current_name(&*gitea(&server.uri()), &server, place, body).await;
    }

    async fn pages(server: &MockServer, at: &str, pages: [serde_json::Value; 3]) {
        for (number, body) in pages.into_iter().enumerate() {
            Mock::given(method("GET"))
                .and(path(at))
                .and(query_param("page", (number + 1).to_string()))
                .and(header("authorization", "token hunter2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(server)
                .await;
        }
    }

    #[tokio::test]
    async fn gitea_works_against_a_stand_in() {
        let server = MockServer::start().await;
        // A server may send fewer than asked for, so only an empty page ends the list.
        let repos = [
            json!([{ "full_name": "acme/shop", "default_branch": "main", "empty": false }]),
            json!([{ "full_name": "acme/new", "default_branch": "main", "empty": true }]),
            json!([]),
        ];
        pages(&server, "/git/api/v1/user/repos", repos).await;
        let branches = [
            json!([{ "name": "feature/next", "commit": { "id": NEXT } }]),
            json!([{ "name": "main", "commit": { "id": MAIN } }]),
            json!([]),
        ];
        pages(&server, "/git/api/v1/repos/acme/shop/branches", branches).await;
        // It may run below a path.
        let git = gitea(&format!("{}/git/", server.uri()));
        assert_eq!(
            git.repos().await.unwrap(),
            [
                Repo { name: "acme/shop".into(), default_branch: Some("main".into()) },
                Repo { name: "acme/new".into(), default_branch: None },
            ]
        );
        assert_eq!(
            git.branches("acme/shop").await.unwrap(),
            [
                Branch { name: "feature/next".into(), commit: NEXT.into() },
                Branch { name: "main".into(), commit: MAIN.into() },
            ]
        );
        assert_eq!(git.branches("acme/other").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn a_new_webhook_takes_the_place_of_an_old_one() {
        const ADDRESS: &str = "https://podnest.test/api/v1/hooks/git/con_1";
        const HOOKS: &str = "/api/v1/repos/acme/shop/hooks";
        let server = MockServer::start().await;
        let hooks = [
            json!([{ "id": 3, "config": { "url": "https://chat.test/" } }]),
            json!([{ "id": 4, "config": { "url": ADDRESS, "content_type": "json" } }]),
            json!([]),
        ];
        pages(&server, HOOKS, hooks).await;
        Mock::given(method("POST"))
            .and(path(HOOKS))
            .and(body_json(json!({
                "type": "gitea", "active": true, "events": ["push", "pull_request"],
                "config": { "url": ADDRESS, "content_type": "json", "secret": "s3cret" },
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 5 })))
            .expect(1)
            .mount(&server)
            .await;
        // Only the old one of the same address goes.
        Mock::given(method("DELETE"))
            .and(path(format!("{HOOKS}/4")))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        gitea(&server.uri()).make_hook("acme/shop", ADDRESS).await.unwrap();
    }

    #[tokio::test]
    async fn a_list_of_webhooks_without_end_is_given_up() {
        // Many small pages, and a few large ones.
        for (filler, asked) in [(0, 10), (900 * 1024, 3)] {
            let server = MockServer::start().await;
            let hook = json!([{ "id": 3, "config": { "x": "x".repeat(filler) } }]);
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_json(hook))
                .expect(asked)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(201))
                .expect(0)
                .mount(&server)
                .await;
            let made = gitea(&server.uri()).make_hook("acme/shop", "https://podnest.test/").await;
            assert!(made.is_err());
        }
    }

    #[tokio::test]
    async fn an_old_webhook_stays_if_no_new_one_can_be_made() {
        let server = MockServer::start().await;
        let old = json!([{ "id": 4, "config": { "url": "https://podnest.test/" } }]);
        pages(&server, "/api/v1/repos/acme/shop/hooks", [old, json!([]), json!([])]).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        let made = gitea(&server.uri()).make_hook("acme/shop", "https://podnest.test/").await;
        assert!(made.is_err());
    }

    #[tokio::test]
    async fn the_clone_address_has_the_token() {
        let git = gitea("https://git.example.com");
        let url = git.clone_url("acme/shop").await.unwrap();
        assert_eq!(url.expose(), "https://git:hunter2@git.example.com/acme/shop.git");
        for bad in ["acme", "acme/shop/more", "../shop", "acme/"] {
            assert!(git.clone_url(bad).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_state_is_shown_next_to_the_commit() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/api/v1/repos/acme/shop/statuses/{MAIN}")))
            .and(header("authorization", "token hunter2"))
            .and(body_json(json!({
                "state": "failure", "context": "podnest/shop",
                "description": "Build failed", "target_url": "https://podnest.test/d/1",
            })))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        let status = CommitStatus {
            repo: "acme/shop".into(),
            commit: MAIN.into(),
            context: "podnest/shop".into(),
            state: CommitState::Failed,
            description: "Build failed".into(),
            url: Some("https://podnest.test/d/1".into()),
        };
        gitea(&server.uri()).report(&status).await.unwrap();
    }

    async fn hook(event: &str, body: &str, signature: Option<&str>) -> Result<Option<HookEvent>> {
        let mut headers = HeaderMap::new();
        headers.insert("x-gitea-event", event.parse().unwrap());
        if let Some(signature) = signature {
            headers.insert("x-gitea-signature", signature.parse().unwrap());
        }
        gitea("https://git.example.com").read_hook(&headers, body.as_bytes()).await
    }

    /// Gitea's signature is only the hex part.
    fn signature(secret: &str, body: &str) -> String {
        sign(&Secret::from(secret), body.as_bytes()).replace("sha256=", "")
    }

    async fn signed(event: &str, body: &str) -> Result<Option<HookEvent>> {
        hook(event, body, Some(&signature("s3cret", body))).await
    }

    #[tokio::test]
    async fn a_comment_is_written_once_and_changed() {
        let server = MockServer::start().await;
        let new = (
            ("POST", "/api/v1/repos/acme/shop/issues/7/comments".into()),
            json!({ "body": "Ready" }),
        );
        let change = (
            ("PATCH", "/api/v1/repos/acme/shop/issues/comments/11".into()),
            json!({ "body": "Removed" }),
        );
        comments(&*gitea(&server.uri()), &server, "acme/shop", [new, change]).await;
    }

    #[tokio::test]
    async fn a_pull_request_is_only_closed_if_it_says_so() {
        let server = MockServer::start().await;
        let place = "/api/v1/repos/acme/shop/pulls/7";
        let git = gitea(&server.uri());
        pulls(&*git, &server, "acme/shop", place, ["open", "closed"], "updated_at").await;
    }

    #[tokio::test]
    async fn a_push_is_read() {
        let body = json!({
            "ref": "refs/heads/feature/next", "after": NEXT,
            "repository": { "full_name": "acme/shop" },
            "head_commit": { "message": "Fix cart", "author": { "name": "Ada" } },
        });
        let push = Push {
            repo: "acme/shop".into(),
            target: PushTarget::Branch("feature/next".into()),
            commit: NEXT.into(),
            message: Some("Fix cart".into()),
            author: Some("Ada".into()),
        };
        let read = signed("push", &body.to_string()).await.unwrap();
        assert_eq!(read, Some(HookEvent::Push(push)));
        let tag = json!({
            "ref": "refs/tags/v1", "after": NEXT, "repository": { "full_name": "acme/shop" },
        });
        assert!(matches!(
            signed("push", &tag.to_string()).await.unwrap(),
            Some(HookEvent::Push(Push { target: PushTarget::Tag(tag), .. })) if tag == "v1"
        ));
    }

    fn pull_request(action: &str, state: &str, head_repo: serde_json::Value) -> String {
        json!({
            "action": action, "number": 7,
            "pull_request": {
                "title": "Add search", "state": state,
                "user": { "login": "ada" }, "updated_at": "2026-12-31T00:00:01Z",
                "head": { "ref": "search", "sha": NEXT, "repo": head_repo },
                "base": { "ref": "main", "sha": MAIN, "repo": { "full_name": "acme/shop" } },
            },
            "repository": { "full_name": "acme/shop", "default_branch": "trunk" },
        })
        .to_string()
    }

    #[tokio::test]
    async fn a_pull_request_is_read() {
        let body = pull_request("synchronized", "open", json!({ "full_name": "acme/shop" }));
        let expected = PullRequest {
            repo: "acme/shop".into(),
            number: 7,
            title: "Add search".into(),
            branch: "search".into(),
            commit: NEXT.into(),
            into: "main".into(),
            from_fork: false,
            open: true,
            author: Some("ada".into()),
            from_repo: Some("acme/shop".into()),
            changed_at: Some(1_798_675_201_000),
            labels: Some(Vec::new()),
            relabeled: false,
            main: Some("trunk".into()),
        };
        let read = signed("pull_request", &body).await.unwrap();
        assert_eq!(read, Some(HookEvent::PullRequest(expected)));
    }

    #[tokio::test]
    async fn closed_and_foreign_pull_requests_are_marked() {
        let closed = pull_request("closed", "closed", json!({ "full_name": "acme/shop" }));
        let Some(HookEvent::PullRequest(closed)) = signed("pull_request", &closed).await.unwrap()
        else {
            panic!("not read")
        };
        assert!(!closed.open && !closed.from_fork);
        // A deleted fork has no repository any more.
        for head in [json!({ "full_name": "eve/shop" }), json!(null)] {
            let body = pull_request("opened", "open", head);
            assert!(matches!(
                signed("pull_request", &body).await.unwrap(),
                Some(HookEvent::PullRequest(PullRequest { from_fork: true, .. }))
            ));
        }
    }

    #[tokio::test]
    async fn a_pull_request_pushed_without_a_branch_counts_as_foreign() {
        // Gitea lets anyone who can read a repository open one with `git push`, and it looks as if
        // it came from the repository itself.
        let body = pull_request("opened", "open", json!({ "full_name": "acme/shop" }))
            .replace(r#""ref":"search""#, r#""ref":"refs/pull/7/head""#);
        assert!(matches!(
            signed("pull_request", &body).await.unwrap(),
            Some(HookEvent::PullRequest(PullRequest { from_fork: true, .. }))
        ));
    }

    #[tokio::test]
    async fn another_target_branch_counts_and_another_title_does_not() {
        let edited = pull_request("edited", "open", json!({ "full_name": "acme/shop" }));
        let mut body: serde_json::Value = serde_json::from_str(&edited).unwrap();
        for changes in [json!({ "title": { "from": "Search" } }), json!({}), json!(null)] {
            body["changes"] = changes;
            assert_eq!(signed("pull_request", &body.to_string()).await.unwrap(), None, "{body}");
        }
        let from = json!({ "from": "lower" });
        // Older versions say only the first.
        for changes in [json!({ "ref": from }), json!({ "ref": from, "base": { "ref": from } })] {
            body["changes"] = changes;
            let read = signed("pull_request", &body.to_string()).await.unwrap();
            let Some(HookEvent::PullRequest(pull)) = read else { panic!("not read: {body}") };
            assert!(pull.into == "main" && pull.open && pull.commit == NEXT, "{pull:?}");
        }
    }

    #[tokio::test]
    async fn a_message_about_a_label_names_all_of_them() {
        let own = json!({ "full_name": "acme/shop" });
        for (action, labels, expected) in [
            ("label_updated", json!([{ "name": "preview" }]), vec!["preview"]),
            ("label_cleared", json!(null), vec![]),
        ] {
            let mut body: serde_json::Value =
                serde_json::from_str(&pull_request(action, "open", own.clone())).unwrap();
            body["pull_request"]["labels"] = labels;
            let read = signed("pull_request", &body.to_string()).await.unwrap();
            let Some(HookEvent::PullRequest(pull)) = read else { panic!("not read: {body}") };
            assert!(pull.relabeled && pull.labels.unwrap() == expected, "{action}");
        }
    }

    #[tokio::test]
    async fn other_messages_do_nothing() {
        let assigned = pull_request("assigned", "open", json!(null));
        assert_eq!(signed("pull_request", &assigned).await.unwrap(), None);
        assert_eq!(signed("issue_comment", "{}").await.unwrap(), None);
        let deleted = json!({
            "ref": "refs/heads/old", "after": "0".repeat(40),
            "repository": { "full_name": "acme/shop" },
        });
        assert_eq!(signed("push", &deleted.to_string()).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_message_that_makes_no_sense_is_refused() {
        let option = json!({
            "ref": "refs/heads/main", "after": "--upload-pack=x",
            "repository": { "full_name": "acme/shop" },
        });
        let bad_head = pull_request("opened", "open", json!(null)).replace(NEXT, "-x");
        for (event, body) in
            [("push", "{}".to_owned()), ("push", option.to_string()), ("pull_request", bad_head)]
        {
            assert_eq!(signed(event, &body).await.unwrap_err().code(), "invalid", "{body}");
        }
    }

    #[tokio::test]
    async fn a_message_from_somebody_else_is_refused() {
        let body = json!({
            "ref": "refs/heads/main", "after": NEXT, "repository": { "full_name": "acme/shop" },
        })
        .to_string();
        assert!(hook("push", &body, None).await.is_err());
        assert!(hook("push", &body, Some(&signature("guess", &body))).await.is_err());

        // Without a secret nothing is accepted.
        let settings = Settings::from([
            ("url".into(), Secret::from("https://git.example.com")),
            ("token".into(), Secret::from("hunter2")),
        ]);
        let git = open::<dyn GitHost>("gitea", settings).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-gitea-event", "push".parse().unwrap());
        headers.insert("x-gitea-signature", signature("", &body).parse().unwrap());
        assert!(git.read_hook(&headers, body.as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn gitea_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = gitea(&server.uri()).repos().await.unwrap_err();
        assert!(error.public_message().contains("Gitea"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
