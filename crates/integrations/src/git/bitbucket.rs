//! Bitbucket Cloud, through its REST API 2.0:
//! <https://developer.atlassian.com/cloud/bitbucket/rest/intro/>
//!
//! Its messages are signed in the header `X-Hub-Signature`:
//! <https://support.atlassian.com/bitbucket-cloud/docs/manage-webhooks/>
//! A server of one's own (Bitbucket Data Center) has another API and is not this.

use async_trait::async_trait;
use http::HeaderMap;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;

use super::{
    Branch, Comment, CommitState, CommitStatus, GitHost, HookEvent, NamedRepo, PullAnswer,
    PullRequest, PullState, Push, PushTarget, Repo, Written, moment,
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, set_login},
    settings::Read,
    signature,
};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "bitbucket",
        name: "Bitbucket",
        label: Label::Experimental,
        fields: &[
            Field::text("email", "Email", "The email address of your Atlassian account."),
            Field::secret(
                "api_token",
                "API token",
                "Create one with scopes at id.atlassian.com under Security. It needs \
                 read:workspace, read:repository, write:repository and read:pullrequest for \
                 Bitbucket.",
            ),
            Field::secret(
                "hook_secret",
                "Webhook secret",
                "Needed to deploy on a push. Enter the same text as Secret in the repository's \
                 webhook.",
            )
            .optional(),
        ],
        open: |settings| {
            // Only set in tests, like in `new`.
            let stand_in = settings.get("url").map(|url| format!("{}/2.0", url.expose()));
            let api = stand_in.as_deref().unwrap_or("https://api.bitbucket.org/2.0");
            Ok(Box::new(Bitbucket::new(settings, api)?))
        },
    }
}

struct Bitbucket {
    http: Http,
    api: Url,
    web: Url,
    email: Secret,
    token: Secret,
    hook_secret: Option<Secret>,
}

#[derive(Deserialize)]
struct Page<T> {
    values: Vec<T>,
    next: Option<String>,
}

#[derive(Deserialize)]
struct Membership {
    workspace: Workspace,
}

#[derive(Deserialize)]
struct Workspace {
    slug: String,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
    mainbranch: Option<Name>,
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

#[derive(Deserialize)]
struct BranchAnswer {
    name: String,
    target: Hash,
}

#[derive(Deserialize)]
struct Hash {
    hash: String,
}

#[derive(Deserialize)]
struct PushMessage {
    repository: HookRepository,
    push: Changes,
}

#[derive(Deserialize)]
struct HookRepository {
    full_name: String,
}

#[derive(Deserialize)]
struct Changes {
    changes: Vec<Change>,
}

#[derive(Deserialize)]
struct Change {
    /// Missing when the branch or tag was deleted.
    new: Option<Ref>,
}

#[derive(Deserialize)]
struct Ref {
    r#type: String,
    name: String,
    target: Target,
}

#[derive(Deserialize)]
struct Target {
    hash: String,
    message: Option<String>,
    author: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    /// Such as `Ada <ada@acme.test>`.
    raw: Option<String>,
}

#[derive(Deserialize)]
struct PullMessage {
    repository: HookRepository,
    pullrequest: Pull,
}

#[derive(Deserialize)]
struct Pull {
    id: u64,
    title: String,
    state: String,
    source: Side,
    destination: Side,
    author: Option<Person>,
    updated_on: Option<String>,
}

#[derive(Deserialize)]
struct Person {
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct Side {
    branch: Name,
    commit: Option<Hash>,
    /// Missing if the fork was deleted.
    repository: Option<HookRepository>,
}

fn unclear() -> Error {
    Error::invalid("body", "This message is not one that Bitbucket sends.")
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|_| unclear())
}

fn is_hex(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn commit(text: String) -> Result<String> {
    if matches!(text.len(), 40 | 64) && is_hex(&text) { Ok(text) } else { Err(unclear()) }
}

/// The first branch or tag that was added or moved. One push can change several, and the rest are
/// left out.
fn read_push(message: PushMessage) -> Result<Option<HookEvent>> {
    for new in message.push.changes.into_iter().filter_map(|change| change.new) {
        let target = match new.r#type.as_str() {
            "branch" => PushTarget::Branch(new.name),
            "tag" | "annotated_tag" => PushTarget::Tag(new.name),
            _ => continue,
        };
        let author = new.target.author.and_then(|author| author.raw).map(|raw| {
            raw.split_once('<').map_or(raw.as_str(), |(name, _)| name).trim().to_owned()
        });
        return Ok(Some(HookEvent::Push(Push {
            repo: message.repository.full_name,
            target,
            commit: commit(new.target.hash)?,
            message: new.target.message.map(|text| text.trim_end().to_owned()),
            author,
        })));
    }
    Ok(None)
}

/// A status key has at most 40 characters. A longer one is replaced by its hash.
fn key(context: &str) -> String {
    if context.len() <= 40 {
        context.to_owned()
    } else {
        hex::encode(&Sha256::digest(context.as_bytes())[..20])
    }
}

fn parts(repo: &str) -> Result<(&str, &str)> {
    let fine = |part: &str| !matches!(part, "" | "." | "..") && !part.contains('/');
    repo.split_once('/')
        .filter(|(workspace, name)| fine(workspace) && fine(name))
        .ok_or_else(|| Error::not_found("repository"))
}

impl Bitbucket {
    fn new(settings: Settings, api: &str) -> Result<Self> {
        // Not a field, because there is only one Bitbucket Cloud. Tests use it for a stand-in.
        let web = if settings.contains_key("url") {
            settings.url("url")?
        } else {
            Url::parse("https://bitbucket.org").map_err(|e| Error::Internal(e.into()))?
        };
        Ok(Self {
            web,
            http: Http::new("Bitbucket", &settings)?,
            api: Url::parse(api).map_err(|error| Error::Internal(error.into()))?,
            email: settings.need("email")?,
            token: settings.need("api_token")?,
            hook_secret: settings.optional("hook_secret"),
        })
    }

    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        self.http.request(method, url).basic_auth(self.email.expose(), Some(self.token.expose()))
    }

    /// An address under one repository.
    fn repo_url(&self, repo: &str, rest: &[&str]) -> Result<Url> {
        let (workspace, name) = parts(repo)?;
        let start = ["repositories", workspace, name];
        join(&self.api, start.into_iter().chain(rest.iter().copied()))
    }

    /// Every item of a list. Each page says where the next one is.
    async fn list<T: DeserializeOwned>(&self, mut url: Url) -> Result<Vec<T>> {
        url.query_pairs_mut().append_pair("pagelen", "100");
        let (mut all, mut pages) = (Vec::new(), 0);
        loop {
            let page: Page<T> = self.http.json(self.request(Method::GET, url)).await?;
            all.extend(page.values);
            pages += 1;
            self.http.check_shown(pages, all.len())?;
            let Some(next) = page.next else { return Ok(all) };
            // The token goes to Bitbucket and nowhere else.
            url = Url::parse(&next)
                .ok()
                .filter(|next| next.origin() == self.api.origin())
                .ok_or_else(|| self.http.error("gave a next page at another address."))?;
        }
    }

    /// Messages about pull requests only have the start of the hash, and a build needs all of it.
    async fn full_hash(&self, repo: &str, short: &str) -> Result<String> {
        if !is_hex(short) {
            return Err(unclear());
        }
        let url = self.repo_url(repo, &["commit", short])?;
        let answer: Hash = self.http.json(self.request(Method::GET, url)).await?;
        commit(answer.hash)
    }

    async fn read_pull_request(&self, message: PullMessage) -> Result<Option<HookEvent>> {
        let repo = message.repository.full_name;
        let pull = message.pullrequest;
        let from_repo = pull.source.repository.map(|source| source.full_name);
        let from_fork = from_repo.as_ref() != Some(&repo);
        let short = pull.source.commit.ok_or_else(unclear)?.hash;
        // A fork is never built, and its commit may not be found in this repository.
        let commit = if from_fork { short } else { self.full_hash(&repo, &short).await? };
        Ok(Some(HookEvent::PullRequest(PullRequest {
            number: pull.id,
            title: pull.title,
            branch: pull.source.branch.name,
            commit,
            into: pull.destination.branch.name,
            from_fork,
            open: pull.state == "OPEN",
            author: pull.author.and_then(|author| author.display_name),
            from_repo,
            changed_at: moment(pull.updated_on.as_deref()),
            labels: None,
            relabeled: false,
            main: None,
            repo,
        })))
    }
}

#[derive(Deserialize)]
struct RepoId {
    uuid: String,
}

#[async_trait]
impl GitHost for Bitbucket {
    async fn repos(&self) -> Result<Vec<Repo>> {
        // There is no list of all repositories, only one per workspace.
        let memberships: Vec<Membership> =
            self.list(join(&self.api, ["user", "workspaces"])?).await?;
        let mut repos = Vec::new();
        for membership in memberships {
            let url = join(&self.api, ["repositories", membership.workspace.slug.as_str()])?;
            let found: Vec<Repository> = self.list(url).await?;
            repos.extend(found.into_iter().map(|r| Repo {
                name: r.full_name,
                default_branch: r.mainbranch.map(|branch| branch.name),
            }));
            self.http.check_shown(1, repos.len())?;
        }
        Ok(repos)
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>> {
        let url = self.repo_url(repo, &["refs", "branches"])?;
        let branches: Vec<BranchAnswer> = self.list(url).await?;
        Ok(branches.into_iter().map(|b| Branch { name: b.name, commit: b.target.hash }).collect())
    }

    async fn clone_url(&self, repo: &str) -> Result<Secret> {
        let (workspace, name) = parts(repo)?;
        let name = format!("{name}.git");
        let mut url = join(&self.web, [workspace, name.as_str()])?;
        set_login(&mut url, "x-bitbucket-api-token-auth", &self.token)?;
        Ok(Secret::from(String::from(url)))
    }

    async fn repo_id(&self, repo: &str) -> Result<Option<String>> {
        let url = self.repo_url(repo, &[])?;
        Ok(Some(self.http.json::<RepoId>(self.request(Method::GET, url)).await?.uuid))
    }

    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>> {
        let secret = self.hook_secret.as_ref().ok_or_else(|| {
            Error::invalid("hook_secret", "Set a hook secret first. Messages without are refused.")
        })?;
        let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
        if !header("x-hub-signature").is_some_and(|s| signature::is_signed(secret, body, s)) {
            return Err(Error::invalid("signature", "The signature of this message is wrong."));
        }
        match header("x-event-key") {
            Some("repo:push") => read_push(read(body)?),
            Some(
                "pullrequest:created"
                | "pullrequest:updated"
                | "pullrequest:fulfilled"
                | "pullrequest:rejected",
            ) => self.read_pull_request(read(body)?).await,
            _ => Ok(None),
        }
    }

    async fn report(&self, status: &CommitStatus) -> Result<()> {
        let state = match status.state {
            CommitState::Pending => "INPROGRESS",
            CommitState::Success => "SUCCESSFUL",
            CommitState::Failed => "FAILED",
        };
        // An address is required, so the commit's own page is the fallback.
        let url = status.url.clone().unwrap_or_else(|| {
            format!("https://bitbucket.org/{}/commits/{}", status.repo, status.commit)
        });
        let address =
            self.repo_url(&status.repo, &["commit", &status.commit, "statuses", "build"])?;
        let body = json!({
            "key": key(&status.context),
            "name": status.context,
            "state": state,
            "description": status.description,
            "url": url,
        });
        self.http.send(self.request(Method::POST, address).json(&body)).await.map(drop)
    }

    /// Bitbucket's "number" is a UUID in braces, and its address takes one in place of the name.
    async fn current_name(&self, number: &str, told: &str) -> Result<Option<String>> {
        let inside = number.strip_prefix('{').and_then(|rest| rest.strip_suffix('}'));
        let is_id = |id: &str| id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-');
        if !inside.is_some_and(|id| id.len() == 36 && is_id(id)) {
            return Ok(None);
        }
        let (workspace, _) = parts(told)?;
        let url = self.repo_url(&format!("{workspace}/{number}"), &[])?;
        let request = self.request(Method::GET, url);
        Ok(Some(self.http.json::<NamedRepo>(request).await?.full_name))
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<Option<PullState>> {
        let url = self.repo_url(repo, &["pullrequests", &number.to_string()])?;
        let request = self.request(Method::GET, url);
        Ok(self.http.json::<PullAnswer>(request).await?.read())
    }

    async fn comment(&self, comment: &Comment) -> Result<Option<String>> {
        let number = comment.pull_request.to_string();
        let mut path = vec!["pullrequests", &*number, "comments"];
        path.extend(comment.id.as_deref());
        let method = if comment.id.is_some() { Method::PUT } else { Method::POST };
        let request = self.request(method, self.repo_url(&comment.repo, &path)?);
        let body = json!({ "content": { "raw": comment.text } });
        let written: Written = self.http.json(request.json(&body)).await?;
        Ok(Some(written.id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::git::tests::{comments, pulls};
    use crate::{open, signature::sign};

    const MAIN: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
    const NEXT: &str = "d049f6c27a2244e12041955e262a404c7faba355";

    fn settings() -> Settings {
        Settings::from([
            ("email".into(), Secret::from("ada@acme.test")),
            ("api_token".into(), Secret::from("hunter2")),
            ("hook_secret".into(), Secret::from("s3cret")),
        ])
    }

    fn bitbucket(server: &MockServer) -> Bitbucket {
        Bitbucket::new(settings(), &format!("{}/2.0", server.uri())).unwrap()
    }

    fn get(at: &str) -> wiremock::MockBuilder {
        Mock::given(method("GET"))
            .and(path(at.to_owned()))
            .and(basic_auth("ada@acme.test", "hunter2"))
    }

    #[tokio::test]
    async fn a_list_of_short_items_has_an_end() {
        let server = MockServer::start().await;
        let next = format!("{}/2.0/user/workspaces", server.uri());
        let item = json!({ "workspace": { "slug": "a" } });
        let page = json!({ "values": vec![item; 20_000], "next": next });
        let answer = ResponseTemplate::new(200).set_body_json(page);
        Mock::given(path("/2.0/user/workspaces")).respond_with(answer).mount(&server).await;
        let error = bitbucket(&server).repos().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn the_name_that_a_repository_has_now_is_asked_for() {
        let server = MockServer::start().await;
        let id = "{5ab0ee25-d1ce-4f4f-9a5b-ee5f1d2d6a0b}";
        get("/2.0/repositories/acme/%7B5ab0ee25-d1ce-4f4f-9a5b-ee5f1d2d6a0b%7D")
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({ "full_name": "acme/store" })),
            )
            .mount(&server)
            .await;
        let git = bitbucket(&server);
        let name = git.current_name(id, "acme/store").await.unwrap();
        assert_eq!(name.as_deref(), Some("acme/store"));
        for odd in ["", "shop", "{shop}", "42"] {
            assert_eq!(git.current_name(odd, "acme/store").await.unwrap(), None, "{odd}");
        }
    }

    fn page(values: Value, next: Option<String>) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({"values": values, "next": next}))
    }

    fn status(context: &str, state: CommitState, url: Option<&str>) -> CommitStatus {
        CommitStatus {
            repo: "acme/shop".into(),
            commit: MAIN.into(),
            context: context.into(),
            state,
            description: "Deploying".into(),
            url: url.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn bitbucket_works_against_a_stand_in() {
        let server = MockServer::start().await;
        get("/2.0/user/workspaces")
            .respond_with(page(json!([{"workspace": {"slug": "acme"}}]), None))
            .mount(&server)
            .await;
        let second = format!("{}/2.0/repositories/acme?page=2", server.uri());
        get("/2.0/repositories/acme")
            .and(query_param("page", "2"))
            .respond_with(page(json!([{"full_name": "acme/empty", "mainbranch": null}]), None))
            .with_priority(1)
            .mount(&server)
            .await;
        get("/2.0/repositories/acme")
            .respond_with(page(
                json!([{"full_name": "acme/shop", "mainbranch": {"name": "main"}}]),
                Some(second),
            ))
            .mount(&server)
            .await;
        get("/2.0/repositories/acme/shop/refs/branches")
            .respond_with(page(json!([{"name": "main", "target": {"hash": MAIN}}]), None))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/2.0/repositories/acme/shop/commit/{MAIN}/statuses/build")))
            .and(basic_auth("ada@acme.test", "hunter2"))
            .and(body_json(json!({
                "key": "podnest/shop",
                "name": "podnest/shop",
                "state": "INPROGRESS",
                "description": "Deploying",
                "url": "https://podnest.test/d/1",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;

        let git = bitbucket(&server);
        assert_eq!(
            git.repos().await.unwrap(),
            [
                Repo { name: "acme/shop".into(), default_branch: Some("main".into()) },
                Repo { name: "acme/empty".into(), default_branch: None },
            ]
        );
        assert_eq!(
            git.branches("acme/shop").await.unwrap(),
            [Branch { name: "main".into(), commit: MAIN.into() }]
        );
        let url = Some("https://podnest.test/d/1");
        git.report(&status("podnest/shop", CommitState::Pending, url)).await.unwrap();
    }

    #[tokio::test]
    async fn a_status_has_a_short_key_and_always_an_address() {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
            .mount(&server)
            .await;
        let long = "podnest/a-shop-with-a-very-long-name-that-goes-on";
        let git = bitbucket(&server);
        git.report(&status(long, CommitState::Success, None)).await.unwrap();
        git.report(&status(&format!("{long}-2"), CommitState::Failed, None)).await.unwrap();
        let sent: Vec<Value> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.body_json().unwrap())
            .collect();
        let key = |i: usize| sent[i]["key"].as_str().unwrap().to_owned();
        assert!(key(0).len() <= 40 && key(1).len() <= 40);
        assert_ne!(key(0), key(1));
        assert_eq!(sent[0]["name"], long);
        assert_eq!(sent[0]["state"], "SUCCESSFUL");
        assert_eq!(sent[1]["state"], "FAILED");
        assert_eq!(sent[0]["url"], format!("https://bitbucket.org/acme/shop/commits/{MAIN}"));
    }

    #[tokio::test]
    async fn the_token_is_not_sent_to_another_address() {
        let server = MockServer::start().await;
        get("/2.0/repositories/acme/shop/refs/branches")
            .respond_with(page(json!([]), Some("https://evil.test/2.0/next".into())))
            .mount(&server)
            .await;
        assert!(bitbucket(&server).branches("acme/shop").await.is_err());
    }

    #[tokio::test]
    async fn bitbucket_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = bitbucket(&server).repos().await.unwrap_err();
        assert!(error.public_message().contains("Bitbucket"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }

    #[tokio::test]
    async fn the_clone_address_has_the_token() {
        let git = open::<dyn GitHost>("bitbucket", settings()).unwrap();
        let url = git.clone_url("acme/shop").await.unwrap();
        assert_eq!(
            url.expose(),
            "https://x%2Dbitbucket%2Dapi%2Dtoken%2Dauth:hunter2@bitbucket.org/acme/shop.git"
        );
        for bad in ["shop", "a/b/c", "acme/..", "/shop"] {
            assert!(git.clone_url(bad).await.is_err(), "{bad}");
        }
    }

    async fn deliver(
        git: &Bitbucket,
        event: &str,
        body: &str,
        signature: Option<&str>,
    ) -> Result<Option<HookEvent>> {
        let mut headers = HeaderMap::new();
        headers.insert("x-event-key", event.parse().unwrap());
        if let Some(signature) = signature {
            headers.insert("x-hub-signature", signature.parse().unwrap());
        }
        git.read_hook(&headers, body.as_bytes()).await
    }

    async fn read(server: &MockServer, event: &str, body: Value) -> Result<Option<HookEvent>> {
        let body = body.to_string();
        let signature = sign(&Secret::from("s3cret"), body.as_bytes());
        deliver(&bitbucket(server), event, &body, Some(&signature)).await
    }

    fn push(new: Value) -> Value {
        json!({
            "repository": {"full_name": "acme/shop"},
            "push": {"changes": [{"new": null}, {"new": new}]},
        })
    }

    #[tokio::test]
    async fn a_comment_is_written_once_and_changed() {
        let server = MockServer::start().await;
        let new = (
            ("POST", "/2.0/repositories/acme/shop/pullrequests/7/comments".into()),
            json!({ "content": { "raw": "Ready" } }),
        );
        let change = (
            ("PUT", "/2.0/repositories/acme/shop/pullrequests/7/comments/11".into()),
            json!({ "content": { "raw": "Removed" } }),
        );
        comments(&bitbucket(&server), &server, "acme/shop", [new, change]).await;
    }

    #[tokio::test]
    async fn a_pull_request_is_only_closed_if_it_says_so() {
        let server = MockServer::start().await;
        let place = "/2.0/repositories/acme/shop/pullrequests/7";
        let git = bitbucket(&server);
        pulls(&git, &server, "acme/shop", place, ["OPEN", "DECLINED"], "updated_on").await;
    }

    #[tokio::test]
    async fn a_push_is_read() {
        let server = MockServer::start().await;
        let body = push(json!({
            "type": "branch",
            "name": "feature/next",
            "target": {"hash": NEXT, "message": "Fix cart\n",
                       "author": {"raw": "Ada <ada@acme.test>"}},
        }));
        let expected = Push {
            repo: "acme/shop".into(),
            target: PushTarget::Branch("feature/next".into()),
            commit: NEXT.into(),
            message: Some("Fix cart".into()),
            author: Some("Ada".into()),
        };
        let event = read(&server, "repo:push", body).await.unwrap();
        assert_eq!(event, Some(HookEvent::Push(expected)));

        let tag = push(json!({"type": "tag", "name": "v1", "target": {"hash": NEXT}}));
        let event = read(&server, "repo:push", tag).await.unwrap();
        assert!(matches!(
            event,
            Some(HookEvent::Push(Push { target: PushTarget::Tag(tag), .. })) if tag == "v1"
        ));
    }

    #[tokio::test]
    async fn a_deleted_branch_and_other_events_do_nothing() {
        let server = MockServer::start().await;
        assert_eq!(read(&server, "repo:push", push(Value::Null)).await.unwrap(), None);
        for event in ["pullrequest:comment_created", "pullrequest:approved", "repo:fork"] {
            assert_eq!(read(&server, event, json!({})).await.unwrap(), None, "{event}");
        }
    }

    fn pull(state: &str, source: Value) -> Value {
        json!({
            "repository": {"full_name": "acme/shop"},
            "pullrequest": {
                "author": { "display_name": "Ada" },
                "updated_on": "2026-12-31T00:00:01.000000+00:00",
                "id": 7,
                "title": "New cart",
                "state": state,
                "source": {
                    "branch": {"name": "cart"},
                    "commit": {"hash": &NEXT[..12]},
                    "repository": source,
                },
                "destination": {"branch": {"name": "main"}},
            },
        })
    }

    #[tokio::test]
    async fn a_pull_request_gets_the_full_commit_hash() {
        let server = MockServer::start().await;
        get(&format!("/2.0/repositories/acme/shop/commit/{}", &NEXT[..12]))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"hash": NEXT})))
            .mount(&server)
            .await;
        let own = json!({"full_name": "acme/shop"});
        let expected = PullRequest {
            repo: "acme/shop".into(),
            number: 7,
            title: "New cart".into(),
            branch: "cart".into(),
            commit: NEXT.into(),
            into: "main".into(),
            from_fork: false,
            open: true,
            author: Some("Ada".into()),
            from_repo: Some("acme/shop".into()),
            changed_at: Some(1_798_675_201_000),
            labels: None,
            relabeled: false,
            main: None,
        };
        let event = read(&server, "pullrequest:created", pull("OPEN", own.clone())).await;
        assert_eq!(event.unwrap(), Some(HookEvent::PullRequest(expected)));

        for (event, state) in [("fulfilled", "MERGED"), ("rejected", "DECLINED")] {
            let event = format!("pullrequest:{event}");
            let event = read(&server, &event, pull(state, own.clone())).await.unwrap();
            assert!(matches!(event, Some(HookEvent::PullRequest(p)) if !p.open), "{state}");
        }
    }

    #[tokio::test]
    async fn a_pull_request_from_a_fork_is_marked_and_needs_no_request() {
        // A commit of a fork may not be found here, and it is never built anyway.
        let server = MockServer::start().await;
        for source in [json!({"full_name": "eve/shop"}), Value::Null] {
            let event = read(&server, "pullrequest:updated", pull("OPEN", source)).await.unwrap();
            assert!(matches!(event, Some(HookEvent::PullRequest(p)) if p.from_fork));
        }
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_message_with_a_wrong_signature_is_refused() {
        let server = MockServer::start().await;
        let git = bitbucket(&server);
        let body = push(json!({"type": "branch", "name": "main", "target": {"hash": NEXT}}));
        let body = body.to_string();
        let wrong = sign(&Secret::from("guess"), body.as_bytes());
        for signature in [None, Some(wrong.as_str())] {
            let error = deliver(&git, "repo:push", &body, signature).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
        }
        // Without a secret nothing is accepted.
        let mut settings = settings();
        settings.remove("hook_secret");
        let git = Bitbucket::new(settings, &server.uri()).unwrap();
        let empty = sign(&Secret::from(""), body.as_bytes());
        assert!(deliver(&git, "repo:push", &body, Some(&empty)).await.is_err());
    }

    #[tokio::test]
    async fn a_message_that_makes_no_sense_is_refused() {
        let server = MockServer::start().await;
        let option = push(json!({"type": "branch", "name": "main",
                                 "target": {"hash": "--upload-pack=x"}}));
        for body in [json!({}), option] {
            let error = read(&server, "repo:push", body).await.unwrap_err();
            assert_eq!(error.code(), "invalid");
        }
    }
}
