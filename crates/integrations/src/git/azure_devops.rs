//! Azure DevOps, the service and the server, through its API 7.1 and its service hooks:
//! <https://learn.microsoft.com/en-us/rest/api/azure/devops/git/>,
//! <https://learn.microsoft.com/en-us/azure/devops/service-hooks/events>
//!
//! A repository is named `project/repository`. Service hooks are not signed, so they prove who
//! they are with a password, sent as basic authentication.

use async_trait::async_trait;
use http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder, Response};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use super::{
    Branch, Comment, CommitState, CommitStatus, GitHost, HookEvent, PullRequest, Push, PushTarget,
    Repo, Written, moment,
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, set_login},
    settings::Read,
    signature,
};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "azure_devops",
        name: "Azure DevOps",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Organization address",
                "Such as https://dev.azure.com/acme. For Azure DevOps Server, the address of the \
                 collection.",
            ),
            Field::secret(
                "token",
                "Personal access token",
                "Create one under User settings, Personal access tokens, with Code (read) and Code \
                 (status).",
            ),
            Field::secret(
                "hook_secret",
                "Hook password",
                "Needed to deploy on a push. In each service hook of the type Web Hooks, enter \
                 podnest as the basic authentication username and this as the password. Send all \
                 resource details.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(AzureDevops::new(settings)?)),
    }
}

struct AzureDevops {
    http: Http,
    url: Url,
    token: Secret,
    hook_secret: Option<Secret>,
}

impl AzureDevops {
    fn new(settings: Settings) -> Result<Self> {
        Ok(Self {
            http: Http::new("Azure DevOps", &settings)?,
            url: settings.url("url")?,
            token: settings.need("token")?,
            hook_secret: settings.optional("hook_secret"),
        })
    }
}

const API: (&str, &str) = ("api-version", "7.1");

#[derive(Deserialize)]
struct List<T> {
    value: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoAnswer {
    name: String,
    project: Name,
    default_branch: Option<String>,
    #[serde(default)]
    is_disabled: bool,
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefAnswer {
    name: String,
    object_id: String,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "eventType")]
    event: String,
    resource: Option<Value>,
    /// When the message was written, so it also grows with each change.
    #[serde(rename = "createdDate")]
    created: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushResource {
    ref_updates: Vec<RefUpdate>,
    repository: RepoName,
    #[serde(default)]
    commits: Vec<CommitAnswer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RefUpdate {
    name: String,
    new_object_id: String,
}

#[derive(Deserialize)]
struct RepoName {
    name: String,
    project: Name,
}

impl RepoName {
    fn full(&self) -> String {
        format!("{}/{}", self.project.name, self.name)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitAnswer {
    commit_id: String,
    comment: Option<String>,
    author: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestResource {
    repository: RepoName,
    pull_request_id: u64,
    status: String,
    title: String,
    source_ref_name: String,
    target_ref_name: String,
    last_merge_source_commit: Head,
    /// Only there if the change comes from a fork.
    fork_source: Option<Value>,
    created_by: Option<Person>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    display_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    commit_id: String,
}

fn is_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn unclear() -> Error {
    Error::invalid(
        "body",
        "This message is not a push or a pull request. Set the service hook to send all resource \
         details.",
    )
}

fn read<T: DeserializeOwned>(resource: Option<Value>) -> Result<T> {
    resource.and_then(|value| serde_json::from_value(value).ok()).ok_or_else(unclear)
}

fn branch_name(name: &str) -> String {
    name.strip_prefix("refs/heads/").unwrap_or(name).to_owned()
}

fn split(repo: &str) -> Result<(&str, &str)> {
    let plain = |part: &str| !matches!(part, "" | "." | "..") && !part.contains('/');
    repo.split_once('/')
        .filter(|(project, name)| plain(project) && plain(name))
        .ok_or_else(|| Error::not_found("repository"))
}

/// One push can change several branches and tags, but a message stands for one deploy, so the
/// first that was not deleted counts.
fn push(push: PushResource) -> Result<Option<HookEvent>> {
    for update in push.ref_updates {
        let target = if let Some(branch) = update.name.strip_prefix("refs/heads/") {
            PushTarget::Branch(branch.to_owned())
        } else if let Some(tag) = update.name.strip_prefix("refs/tags/") {
            PushTarget::Tag(tag.to_owned())
        } else {
            continue;
        };
        let commit = update.new_object_id;
        if !is_commit(&commit) {
            return Err(unclear());
        }
        // Only zeros mean that it was deleted.
        if commit.bytes().all(|b| b == b'0') {
            continue;
        }
        let (message, author) = push
            .commits
            .into_iter()
            .find(|c| c.commit_id == commit)
            .map_or((None, None), |c| (c.comment, c.author.and_then(|author| author.name)));
        let repo = push.repository.full();
        return Ok(Some(HookEvent::Push(Push { repo, target, commit, message, author })));
    }
    Ok(None)
}

fn pull_request(pull: PullRequestResource, created: Option<&str>) -> Result<Option<HookEvent>> {
    let commit = pull.last_merge_source_commit.commit_id;
    if !is_commit(&commit) {
        return Err(unclear());
    }
    let from_repo = match &pull.fork_source {
        None => Some(pull.repository.full()),
        Some(fork) => {
            RepoName::deserialize(&fork["repository"]).ok().map(|repository| repository.full())
        }
    };
    Ok(Some(HookEvent::PullRequest(PullRequest {
        repo: pull.repository.full(),
        number: pull.pull_request_id,
        title: pull.title,
        branch: branch_name(&pull.source_ref_name),
        commit,
        into: branch_name(&pull.target_ref_name),
        from_fork: pull.fork_source.is_some(),
        open: pull.status == "active",
        author: pull.created_by.and_then(|person| person.display_name),
        from_repo,
        changed_at: moment(created),
        labels: None,
        relabeled: false,
        main: None,
    })))
}

impl AzureDevops {
    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = join(&self.url, path.iter().copied())?;
        Ok(self
            .http
            .request(method, url)
            .basic_auth("", Some(self.token.expose()))
            // Or a wrong token is answered with the address of a sign-in page.
            .header("x-tfs-fedauthredirect", "Suppress"))
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response> {
        let answer = self.http.send(request.query(&[API])).await?;
        // A sign-in page, where the token should have been enough.
        if answer.status() == StatusCode::NON_AUTHORITATIVE_INFORMATION {
            return Err(Error::invalid(
                "connection",
                "Azure DevOps refused the sign-in details. Check that they are right and allow \
                 this.",
            ));
        }
        Ok(answer)
    }

    async fn list<T: DeserializeOwned>(&self, answer: Response) -> Result<Vec<T>> {
        let body = self.http.body(answer).await?;
        serde_json::from_slice::<List<T>>(&body)
            .map(|list| list.value)
            .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))
    }
}

#[derive(Deserialize)]
struct RepoId {
    id: String,
}

#[async_trait]
impl GitHost for AzureDevops {
    async fn repos(&self) -> Result<Vec<Repo>> {
        // This list comes whole, without pages.
        let request = self.request(Method::GET, &["_apis", "git", "repositories"])?;
        let repos: Vec<RepoAnswer> = self.list(self.send(request).await?).await?;
        Ok(repos
            .into_iter()
            .filter(|repo| !repo.is_disabled)
            .map(|repo| Repo {
                name: format!("{}/{}", repo.project.name, repo.name),
                default_branch: repo.default_branch.as_deref().map(branch_name),
            })
            .collect())
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>> {
        let (project, name) = split(repo)?;
        let path = [project, "_apis", "git", "repositories", name, "refs"];
        let mut branches = Vec::new();
        let mut next: Option<String> = None;
        let mut pages = 0;
        loop {
            let mut request =
                self.request(Method::GET, &path)?.query(&[("filter", "heads/"), ("$top", "1000")]);
            if let Some(next) = &next {
                request = request.query(&[("continuationToken", next)]);
            }
            let answer = match self.send(request).await {
                Err(Error::NotFound { .. }) => return Err(Error::not_found("repository")),
                answer => answer?,
            };
            next = answer
                .headers()
                .get("x-ms-continuationtoken")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let refs: Vec<RefAnswer> = self.list(answer).await?;
            branches.extend(
                refs.into_iter()
                    .map(|r| Branch { name: branch_name(&r.name), commit: r.object_id }),
            );
            if next.is_none() {
                return Ok(branches);
            }
            pages += 1;
            self.http.check_shown(pages, branches.len())?;
        }
    }

    async fn clone_url(&self, repo: &str) -> Result<Secret> {
        let (project, name) = split(repo)?;
        let mut url = join(&self.url, [project, "_git", name])?;
        // With a token as the password, the name does not matter.
        set_login(&mut url, "git", &self.token)?;
        Ok(Secret::from(String::from(url)))
    }

    async fn repo_id(&self, repo: &str) -> Result<Option<String>> {
        let (project, name) = split(repo)?;
        let path = [project, "_apis", "git", "repositories", name];
        Ok(Some(self.http.json::<RepoId>(self.request(Method::GET, &path)?).await?.id))
    }

    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>> {
        let secret = self.hook_secret.as_ref().ok_or_else(|| {
            Error::invalid(
                "hook_secret",
                "Set a hook password first. Messages without are refused.",
            )
        })?;
        // What the header has to be. It is built here and never sent.
        let expected = self
            .http
            .get(self.url.clone())
            .basic_auth("podnest", Some(secret.expose()))
            .build()
            .map_err(|error| self.http.failed(error))?;
        let same = match (expected.headers().get(AUTHORIZATION), headers.get(AUTHORIZATION)) {
            // Comparing signatures of both takes the same time wherever they differ.
            (Some(expected), Some(given)) => signature::is_signed(
                secret,
                expected.as_bytes(),
                &signature::sign(secret, given.as_bytes()),
            ),
            _ => false,
        };
        if !same {
            return Err(Error::invalid("token", "The password of this message is wrong."));
        }
        let message: Message = serde_json::from_slice(body).map_err(|_| unclear())?;
        match message.event.as_str() {
            "git.push" => push(read(message.resource)?),
            // Not `merged`, which only says that a merge was tried.
            "git.pullrequest.created" | "git.pullrequest.updated" => {
                pull_request(read(message.resource)?, message.created.as_deref())
            }
            _ => Ok(None),
        }
    }

    async fn report(&self, status: &CommitStatus) -> Result<()> {
        let (project, name) = split(&status.repo)?;
        let state = match status.state {
            CommitState::Pending => "pending",
            CommitState::Success => "succeeded",
            CommitState::Failed => "failed",
        };
        let (genre, context) =
            status.context.split_once('/').unwrap_or(("podnest", &status.context));
        let mut body = json!({
            "state": state,
            "description": status.description,
            "context": { "genre": genre, "name": context },
        });
        if let Some(url) = &status.url {
            body["targetUrl"] = json!(url);
        }
        let commits = ["commits", &status.commit, "statuses"];
        let path = [project, "_apis", "git", "repositories", name].into_iter().chain(commits);
        let request = self.request(Method::POST, &path.collect::<Vec<_>>())?.json(&body);
        self.send(request).await.map(drop)
    }

    async fn comment(&self, comment: &Comment) -> Result<Option<String>> {
        let (project, name) = split(&comment.repo)?;
        let number = comment.pull_request.to_string();
        let mut path = vec![project, "_apis", "git", "repositories", name];
        path.extend(["pullRequests", &*number, "threads"]);
        if let Some(id) = &comment.id {
            // The first one of its thread.
            path.extend([&**id, "comments", "1"]);
            let body = json!({ "content": comment.text });
            self.send(self.request(Method::PATCH, &path)?.json(&body)).await?;
            return Ok(Some(id.clone()));
        }
        // Closed, because a project can ask that all others are answered before a merge.
        let body = json!({
            "comments": [{ "parentCommentId": 0, "content": comment.text, "commentType": 1 }],
            "status": 4,
        });
        let answer = self.send(self.request(Method::POST, &path)?.json(&body)).await?;
        let answer = self.http.body(answer).await?;
        let written: Written = serde_json::from_slice(&answer)
            .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))?;
        Ok(Some(written.id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::git::tests::comments;
    use crate::open;

    const MAIN: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
    const NEXT: &str = "d049f6c27a2244e12041955e262a404c7faba355";
    /// `:hunter2` and `podnest:s3cret` in base64.
    const TOKEN: &str = "Basic Omh1bnRlcjI=";
    const HOOK: &str = "Basic cG9kbmVzdDpzM2NyZXQ=";

    fn azure(address: &str) -> Box<dyn GitHost> {
        let settings = Settings::from([
            ("url".into(), Secret::from(address)),
            ("token".into(), Secret::from("hunter2")),
            ("hook_secret".into(), Secret::from("s3cret")),
        ]);
        open("azure_devops", settings).unwrap()
    }

    fn ok(body: Value) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(body)
    }

    #[tokio::test]
    async fn azure_devops_works_against_a_stand_in() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/acme/_apis/git/repositories"))
            .and(query_param("api-version", "7.1"))
            .and(header("authorization", TOKEN))
            .respond_with(ok(json!({ "value": [
                { "name": "shop", "project": { "name": "Web Team" },
                  "defaultBranch": "refs/heads/main" },
                { "name": "new", "project": { "name": "Web Team" } },
                { "name": "old", "project": { "name": "Web Team" }, "isDisabled": true },
            ] })))
            .mount(&server)
            .await;
        let refs = "/acme/Web%20Team/_apis/git/repositories/shop/refs";
        Mock::given(path(refs))
            .and(query_param("filter", "heads/"))
            .and(query_param_is_missing("continuationToken"))
            .respond_with(
                ok(json!({ "value": [{ "name": "refs/heads/feature/next", "objectId": NEXT }] }))
                    .insert_header("x-ms-continuationtoken", "more"),
            )
            .mount(&server)
            .await;
        Mock::given(path(refs))
            .and(query_param("continuationToken", "more"))
            .respond_with(ok(json!({ "value": [{ "name": "refs/heads/main", "objectId": MAIN }] })))
            .mount(&server)
            .await;
        let git = azure(&format!("{}/acme", server.uri()));
        assert_eq!(
            git.repos().await.unwrap(),
            [
                Repo { name: "Web Team/shop".into(), default_branch: Some("main".into()) },
                Repo { name: "Web Team/new".into(), default_branch: None },
            ]
        );
        assert_eq!(
            git.branches("Web Team/shop").await.unwrap(),
            [
                Branch { name: "feature/next".into(), commit: NEXT.into() },
                Branch { name: "main".into(), commit: MAIN.into() },
            ]
        );
        assert_eq!(git.branches("Web Team/other").await.unwrap_err().code(), "not_found");
    }

    #[tokio::test]
    async fn the_clone_address_has_the_token() {
        let git = azure("https://dev.azure.com/acme");
        let url = git.clone_url("Web Team/shop").await.unwrap();
        assert_eq!(url.expose(), "https://git:hunter2@dev.azure.com/acme/Web%20Team/_git/shop");
        for bad in ["shop", "../shop", "a/b/c", "a/"] {
            assert!(git.clone_url(bad).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_state_is_shown_next_to_the_commit() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/p/_apis/git/repositories/shop/commits/{MAIN}/statuses")))
            .and(query_param("api-version", "7.1"))
            .and(header("authorization", TOKEN))
            .and(body_json(json!({
                "state": "succeeded", "description": "Deployed",
                "context": { "genre": "podnest", "name": "shop" },
                "targetUrl": "https://podnest.test/d/1",
            })))
            .respond_with(ok(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let status = CommitStatus {
            repo: "p/shop".into(),
            commit: MAIN.into(),
            context: "podnest/shop".into(),
            state: CommitState::Success,
            description: "Deployed".into(),
            url: Some("https://podnest.test/d/1".into()),
        };
        azure(&server.uri()).report(&status).await.unwrap();
    }

    async fn hook(body: &Value, authorization: Option<&str>) -> Result<Option<HookEvent>> {
        let mut headers = HeaderMap::new();
        if let Some(authorization) = authorization {
            headers.insert(AUTHORIZATION, authorization.parse().unwrap());
        }
        azure("https://dev.azure.com/acme").read_hook(&headers, body.to_string().as_bytes()).await
    }

    fn repository() -> Value {
        json!({ "name": "shop", "project": { "name": "Web Team" } })
    }

    fn push(updates: Value) -> Value {
        json!({ "eventType": "git.push", "resource": {
            "refUpdates": updates,
            "repository": repository(),
            "commits": [{ "commitId": NEXT, "comment": "Fix cart", "author": { "name": "Ada" } }],
        } })
    }

    #[tokio::test]
    async fn a_comment_is_written_once_and_changed() {
        let server = MockServer::start().await;
        let new = (
            ("POST", "/p/_apis/git/repositories/shop/pullRequests/7/threads".into()),
            json!({
                "comments": [{ "parentCommentId": 0, "content": "Ready", "commentType": 1 }],
                "status": 4,
            }),
        );
        let change = (
            ("PATCH", "/p/_apis/git/repositories/shop/pullRequests/7/threads/11/comments/1".into()),
            json!({ "content": "Removed" }),
        );
        comments(&*azure(&server.uri()), &server, "p/shop", [new, change]).await;
    }

    #[tokio::test]
    async fn a_push_is_read() {
        let none = "0".repeat(40);
        // One push can change several branches. A deleted one is passed over.
        let body = push(json!([
            { "name": "refs/heads/old", "newObjectId": none },
            { "name": "refs/heads/feature/next", "newObjectId": NEXT },
        ]));
        let expected = Push {
            repo: "Web Team/shop".into(),
            target: PushTarget::Branch("feature/next".into()),
            commit: NEXT.into(),
            message: Some("Fix cart".into()),
            author: Some("Ada".into()),
        };
        assert_eq!(hook(&body, Some(HOOK)).await.unwrap(), Some(HookEvent::Push(expected)));
        let tag = push(json!([{ "name": "refs/tags/v1", "newObjectId": MAIN }]));
        assert!(matches!(
            hook(&tag, Some(HOOK)).await.unwrap(),
            Some(HookEvent::Push(Push { target: PushTarget::Tag(tag), message: None, .. }))
                if tag == "v1"
        ));
    }

    fn pull_request(event: &str, status: &str) -> Value {
        json!({ "eventType": event, "createdDate": "2026-12-31T00:00:01.0000000Z", "resource": {
            "createdBy": { "displayName": "Ada" },
            "repository": repository(), "pullRequestId": 7, "status": status,
            "title": "Add search",
            "sourceRefName": "refs/heads/search", "targetRefName": "refs/heads/main",
            "lastMergeSourceCommit": { "commitId": NEXT },
        } })
    }

    #[tokio::test]
    async fn a_pull_request_is_read() {
        let body = pull_request("git.pullrequest.created", "active");
        let expected = PullRequest {
            repo: "Web Team/shop".into(),
            number: 7,
            title: "Add search".into(),
            branch: "search".into(),
            commit: NEXT.into(),
            into: "main".into(),
            from_fork: false,
            open: true,
            author: Some("Ada".into()),
            from_repo: Some("Web Team/shop".into()),
            changed_at: Some(1_798_675_201_000),
            labels: None,
            relabeled: false,
            main: None,
        };
        let read = hook(&body, Some(HOOK)).await.unwrap();
        assert_eq!(read, Some(HookEvent::PullRequest(expected)));

        let mut body = pull_request("git.pullrequest.updated", "completed");
        body["resource"]["forkSource"] = json!({ "name": "refs/heads/search" });
        assert!(matches!(
            hook(&body, Some(HOOK)).await.unwrap(),
            Some(HookEvent::PullRequest(PullRequest { open: false, from_fork: true, .. }))
        ));
    }

    #[tokio::test]
    async fn other_messages_do_nothing() {
        let comment = json!({ "eventType": "ms.vss-code.git-pullrequest-comment-event" });
        assert_eq!(hook(&comment, Some(HOOK)).await.unwrap(), None);
        let merge_tried = pull_request("git.pullrequest.merged", "active");
        assert_eq!(hook(&merge_tried, Some(HOOK)).await.unwrap(), None);
        let deleted = push(json!([{ "name": "refs/heads/old", "newObjectId": "0".repeat(40) }]));
        assert_eq!(hook(&deleted, Some(HOOK)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_message_that_makes_no_sense_is_refused() {
        let option = push(json!([{ "name": "refs/heads/main", "newObjectId": "--upload-pack=x" }]));
        // What is sent with "Resource details to send" set to Minimal.
        let minimal = json!({ "eventType": "git.push", "resource": { "url": "https://x.test" } });
        for body in [json!({}), option, minimal] {
            assert_eq!(hook(&body, Some(HOOK)).await.unwrap_err().code(), "invalid", "{body}");
        }
    }

    #[tokio::test]
    async fn a_message_from_somebody_else_is_refused() {
        let body = push(json!([{ "name": "refs/heads/main", "newObjectId": NEXT }]));
        // Nothing, the wrong password and the token.
        for wrong in [None, Some("Basic cG9kbmVzdDpndWVzcw=="), Some(TOKEN)] {
            assert!(hook(&body, wrong).await.is_err(), "{wrong:?}");
        }
        // Without a password nothing is accepted.
        let settings = Settings::from([
            ("url".into(), Secret::from("https://dev.azure.com/acme")),
            ("token".into(), Secret::from("hunter2")),
        ]);
        let git = open::<dyn GitHost>("azure_devops", settings).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, "Basic cG9kbmVzdDo=".parse().unwrap());
        assert!(git.read_hook(&headers, body.to_string().as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn azure_devops_explains_a_refusal() {
        // It answers a bad token with a sign-in page and 203 as often as with 401.
        for status in [401, 203] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(status).set_body_string("<html>Sign in</html>");
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let error = azure(&server.uri()).repos().await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{status}");
            assert!(error.public_message().contains("Azure DevOps"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }
}
