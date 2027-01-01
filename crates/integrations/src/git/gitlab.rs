//! GitLab, on gitlab.com or a server of one's own, through its REST API v4:
//! <https://docs.gitlab.com/api/rest/>
//!
//! Its messages carry the hook secret itself in the header `X-Gitlab-Token`:
//! <https://docs.gitlab.com/user/project/integrations/webhooks/>

use async_trait::async_trait;
use http::HeaderMap;
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use url::Url;

use super::LabelAnswer;
use super::hooks;
use super::no_hook_secret;
use super::{
    Branch, Comment, CommitState, CommitStatus, GitHost, HookEvent, PullAnswer, PullRequest,
    PullState, Push, PushTarget, Repo, Written, is_number, moment,
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, set_login},
    settings::Read,
    signature,
};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "gitlab",
        name: "GitLab",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "url",
                "Address",
                "Only for your own GitLab server, such as https://git.example.com.",
            )
            .optional(),
            Field::secret(
                "token",
                "Access token",
                "Create a personal, group or project access token with the scope api, under \
                 Access tokens.",
            ),
            Field::secret(
                "hook_secret",
                "Webhook secret token",
                "Needed to deploy on a push. Enter the same text as Secret token in the \
                 project's webhook.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(GitLab::new(settings)?)),
    }
}

struct GitLab {
    http: Http,
    url: Url,
    token: Secret,
    hook_secret: Option<Secret>,
}

#[derive(Deserialize)]
struct Project {
    path_with_namespace: String,
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct BranchAnswer {
    name: String,
    commit: Commit,
}

#[derive(Deserialize)]
struct Commit {
    id: String,
}

#[derive(Deserialize)]
struct Kind {
    object_kind: String,
}

#[derive(Deserialize)]
struct PushMessage {
    r#ref: String,
    /// The commit. Missing when the branch or tag was deleted. `after` would be the tag itself for
    /// a tag with a message.
    checkout_sha: Option<String>,
    project: HookProject,
    #[serde(default)]
    commits: Vec<PushCommit>,
    user_name: Option<String>,
}

#[derive(Deserialize)]
struct HookProject {
    path_with_namespace: String,
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct PushCommit {
    id: String,
    message: Option<String>,
    author: Option<Author>,
}

#[derive(Deserialize)]
struct Author {
    name: Option<String>,
}

#[derive(Deserialize)]
struct MergeMessage {
    project: HookProject,
    object_attributes: MergeRequest,
    #[serde(default)]
    changes: Changes,
}

#[derive(Deserialize)]
struct MergeRequest {
    iid: u64,
    title: String,
    action: Option<String>,
    state: String,
    source_branch: String,
    target_branch: String,
    source_project_id: Option<u64>,
    target_project_id: u64,
    last_commit: Commit,
    /// Only there when new commits arrived.
    oldrev: Option<String>,
    source: Option<HookProject>,
    updated_at: Option<String>,
    labels: Option<Vec<LabelAnswer>>,
}

#[derive(Default, Deserialize)]
struct Changes {
    target_branch: Option<serde::de::IgnoredAny>,
    labels: Option<serde::de::IgnoredAny>,
}

fn unclear() -> Error {
    Error::invalid("body", "This message is not one that GitLab sends.")
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|_| unclear())
}

fn commit(text: String) -> Result<String> {
    let full = matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit());
    if full { Ok(text) } else { Err(unclear()) }
}

fn read_push(message: PushMessage) -> Result<Option<HookEvent>> {
    // Missing or only zeros means that it was deleted.
    let Some(sha) = message.checkout_sha.filter(|sha| sha.bytes().any(|b| b != b'0')) else {
        return Ok(None);
    };
    let target = if let Some(branch) = message.r#ref.strip_prefix("refs/heads/") {
        PushTarget::Branch(branch.to_owned())
    } else if let Some(tag) = message.r#ref.strip_prefix("refs/tags/") {
        PushTarget::Tag(tag.to_owned())
    } else {
        return Ok(None);
    };
    let newest = message.commits.into_iter().find(|commit| commit.id == sha);
    let (text, author) = newest.map_or((None, None), |commit| {
        (commit.message, commit.author.and_then(|author| author.name))
    });
    Ok(Some(HookEvent::Push(Push {
        repo: message.project.path_with_namespace,
        target,
        commit: commit(sha)?,
        message: text,
        author: author.or(message.user_name),
    })))
}

fn read_merge_request(message: MergeMessage) -> Result<Option<HookEvent>> {
    let request = message.object_attributes;
    let changed = request.oldrev.is_some() || message.changes.target_branch.is_some();
    let mut relabeled = false;
    match request.action.as_deref() {
        Some("open" | "reopen" | "close" | "merge") => {}
        Some("update") if changed => {}
        Some("update") if message.changes.labels.is_some() => relabeled = true,
        _ => return Ok(None),
    }
    Ok(Some(HookEvent::PullRequest(PullRequest {
        repo: message.project.path_with_namespace,
        number: request.iid,
        title: request.title,
        branch: request.source_branch,
        commit: commit(request.last_commit.id)?,
        into: request.target_branch,
        // A deleted fork has no id any more.
        from_fork: request.source_project_id != Some(request.target_project_id),
        open: request.state == "opened",
        // The message only names the person who did the last step.
        author: None,
        from_repo: request.source.map(|source| source.path_with_namespace),
        changed_at: moment(request.updated_at.as_deref()),
        labels: request.labels.map(|all| all.into_iter().map(|label| label.name).collect()),
        relabeled,
        main: message.project.default_branch,
    })))
}

impl GitLab {
    fn new(mut settings: Settings) -> Result<Self> {
        settings.entry("url".into()).or_insert_with(|| Secret::from("https://gitlab.com"));
        Ok(Self {
            http: Http::new("GitLab", &settings)?,
            url: settings.url("url")?,
            token: settings.need("token")?,
            hook_secret: settings.optional("hook_secret"),
        })
    }

    /// A request about one repository, or about all of them if `repo` is empty.
    fn api(&self, method: Method, repo: &str, rest: &[&str]) -> Result<RequestBuilder> {
        let mut path = vec!["api", "v4", "projects"];
        // The whole name is one part of the path, with its slashes encoded.
        path.extend((!repo.is_empty()).then_some(repo));
        path.extend_from_slice(rest);
        let url = join(&self.url, path)?;
        Ok(self.http.request(method, url).header("private-token", self.token.expose()))
    }

    /// Every item of a list, page by page.
    async fn list<T: DeserializeOwned>(
        &self,
        repo: &str,
        rest: &[&str],
        query: &[(&str, &str)],
    ) -> Result<Vec<T>> {
        let mut all = Vec::new();
        let mut page = String::from("1");
        let mut pages = 0;
        while !page.is_empty() {
            let request = self
                .api(Method::GET, repo, rest)?
                .query(query)
                .query(&[("per_page", "100"), ("page", page.as_str())]);
            let answer = self.http.send(request).await?;
            let next = answer.headers().get("x-next-page").and_then(|value| value.to_str().ok());
            page = next.unwrap_or_default().to_owned();
            let body = self.http.body(answer).await?;
            let items: Vec<T> = serde_json::from_slice(&body)
                .map_err(|_| self.http.error("gave an answer that Podnest does not understand."))?;
            all.extend(items);
            pages += 1;
            self.http.check_shown(pages, all.len())?;
        }
        Ok(all)
    }
}

#[derive(Deserialize)]
struct RepoId {
    id: u64,
}

#[async_trait]
impl GitHost for GitLab {
    async fn repos(&self) -> Result<Vec<Repo>> {
        let query = [("membership", "true"), ("simple", "true")];
        let projects: Vec<Project> = self.list("", &[], &query).await?;
        let repo =
            |p: Project| Repo { name: p.path_with_namespace, default_branch: p.default_branch };
        Ok(projects.into_iter().map(repo).collect())
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>> {
        let branches: Vec<BranchAnswer> = self.list(repo, &["repository", "branches"], &[]).await?;
        Ok(branches.into_iter().map(|b| Branch { name: b.name, commit: b.commit.id }).collect())
    }

    async fn clone_url(&self, repo: &str) -> Result<Secret> {
        let Some((group, name)) = repo.rsplit_once('/') else {
            return Err(Error::not_found("repository"));
        };
        let name = format!("{name}.git");
        let mut url = join(&self.url, group.split('/').chain([name.as_str()]))?;
        set_login(&mut url, "oauth2", &self.token)?;
        Ok(Secret::from(String::from(url)))
    }

    async fn repo_id(&self, repo: &str) -> Result<Option<String>> {
        let request = self.api(Method::GET, repo, &[])?;
        Ok(Some(self.http.json::<RepoId>(request).await?.id.to_string()))
    }

    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>> {
        let secret = self.hook_secret.as_ref().ok_or_else(no_hook_secret)?;
        let token = headers.get("x-gitlab-token").map(|value| value.as_bytes());
        // Comparing the signatures of both takes the same time for every wrong token.
        let expected = signature::sign(secret, secret.expose().as_bytes());
        if !token.is_some_and(|token| signature::is_signed(secret, token, &expected)) {
            return Err(Error::invalid("token", "The secret token of this message is wrong."));
        }
        match read::<Kind>(body)?.object_kind.as_str() {
            "push" | "tag_push" => read_push(read(body)?),
            "merge_request" => read_merge_request(read(body)?),
            _ => Ok(None),
        }
    }

    async fn make_hook(&self, repo: &str, address: &str) -> Result<()> {
        let secret = self.hook_secret.as_ref().ok_or_else(no_hook_secret)?;
        let ask = |page: u32| {
            let request = self.api(Method::GET, repo, &["hooks"])?;
            Ok(request.query(&[("per_page", 100), ("page", page)]))
        };
        let hooks = hooks(&self.http, ask).await?;
        let body = json!({
            "url": address,
            "token": secret.expose(),
            "push_events": true,
            "tag_push_events": true,
            "merge_requests_events": true,
            "enable_ssl_verification": true,
        });
        let request = match hooks.into_iter().find(|hook| hook.goes_to(address)) {
            Some(hook) => self.api(Method::PUT, repo, &["hooks", &hook.id.to_string()])?,
            None => self.api(Method::POST, repo, &["hooks"])?,
        };
        self.http.send(request.json(&body)).await.map(drop)
    }

    async fn report(&self, status: &CommitStatus) -> Result<()> {
        // A deploy that is under way shows as running, not as waiting for a runner.
        let state = match status.state {
            CommitState::Pending => "running",
            CommitState::Success => "success",
            CommitState::Failed => "failed",
        };
        let mut body = json!({
            "state": state,
            "name": status.context,
            "description": status.description,
        });
        if let Some(url) = &status.url {
            body["target_url"] = json!(url);
        }
        let request = self.api(Method::POST, &status.repo, &["statuses", &status.commit])?;
        match self.http.send(request.json(&body)).await {
            // The state is already the one that was sent.
            Err(error) if error.public_message().contains("Cannot transition status") => Ok(()),
            answer => answer.map(drop),
        }
    }

    async fn current_name(&self, number: &str, _told: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Project {
            path_with_namespace: String,
        }
        if !is_number(number) {
            return Ok(None);
        }
        let request = self.api(Method::GET, number, &[])?;
        Ok(Some(self.http.json::<Project>(request).await?.path_with_namespace))
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<Option<PullState>> {
        let request = self.api(Method::GET, repo, &["merge_requests", &number.to_string()])?;
        Ok(self.http.json::<PullAnswer>(request).await?.read())
    }

    async fn comment(&self, comment: &Comment) -> Result<Option<String>> {
        let number = comment.pull_request.to_string();
        let notes = ["merge_requests", &*number, "notes"];
        let request = match &comment.id {
            Some(id) => {
                let path = [notes[0], notes[1], notes[2], &**id];
                self.api(Method::PUT, &comment.repo, &path)?
            }
            None => self.api(Method::POST, &comment.repo, &notes)?,
        };
        let written: Written =
            self.http.json(request.json(&json!({ "body": comment.text }))).await?;
        Ok(Some(written.id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::git::tests::{comments, pulls};
    use crate::open;

    const MAIN: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
    const NEXT: &str = "d049f6c27a2244e12041955e262a404c7faba355";

    fn settings(url: &str) -> Settings {
        Settings::from([
            ("url".into(), Secret::from(url)),
            ("token".into(), Secret::from("hunter2")),
            ("hook_secret".into(), Secret::from("s3cret")),
        ])
    }

    fn gitlab(url: &str) -> Box<dyn GitHost> {
        open("gitlab", settings(url)).unwrap()
    }

    #[tokio::test]
    async fn the_name_that_a_project_has_now_is_asked_for() {
        let server = MockServer::start().await;
        let body = json!({ "id": 42, "path_with_namespace": "acme/store" });
        let place = "/api/v4/projects/42";
        crate::git::tests::current_name(&*gitlab(&server.uri()), &server, place, body).await;
    }

    fn status(state: CommitState) -> CommitStatus {
        CommitStatus {
            repo: "acme/web/shop".into(),
            commit: MAIN.into(),
            context: "podnest/shop".into(),
            state,
            description: "Deploying".into(),
            url: Some("https://podnest.test/d/1".into()),
        }
    }

    #[tokio::test]
    async fn a_list_without_an_end_is_an_error() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(200).insert_header("x-next-page", "2");
        Mock::given(any()).respond_with(answer.set_body_json(json!([]))).mount(&server).await;
        let gitlab = GitLab::new(settings(&server.uri())).unwrap();
        let error = gitlab.list::<Value>("acme/web", &[], &[]).await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
    }

    #[tokio::test]
    async fn gitlab_works_against_a_stand_in() {
        let server = MockServer::start().await;
        let pages = [("1", "2", "acme/web/shop", Some("main")), ("2", "", "acme/empty", None)];
        for (page, next, name, default) in pages {
            Mock::given(method("GET"))
                .and(path("/api/v4/projects"))
                .and(query_param("membership", "true"))
                .and(query_param("page", page))
                .and(header("private-token", "hunter2"))
                .respond_with(
                    ResponseTemplate::new(200).insert_header("x-next-page", next).set_body_json(
                        json!([{"path_with_namespace": name, "default_branch": default}]),
                    ),
                )
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/acme%2Fweb%2Fshop/repository/branches"))
            .and(header("private-token", "hunter2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([{"name": "main", "commit": {"id": MAIN}}])),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/api/v4/projects/acme%2Fweb%2Fshop/statuses/{MAIN}")))
            .and(header("private-token", "hunter2"))
            .and(body_json(json!({
                "state": "running",
                "name": "podnest/shop",
                "description": "Deploying",
                "target_url": "https://podnest.test/d/1",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;

        let git = gitlab(&server.uri());
        assert_eq!(
            git.repos().await.unwrap(),
            [
                Repo { name: "acme/web/shop".into(), default_branch: Some("main".into()) },
                Repo { name: "acme/empty".into(), default_branch: None },
            ]
        );
        assert_eq!(
            git.branches("acme/web/shop").await.unwrap(),
            [Branch { name: "main".into(), commit: MAIN.into() }]
        );
        git.report(&status(CommitState::Pending)).await.unwrap();
    }

    #[tokio::test]
    async fn the_same_state_twice_is_not_an_error() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(400)
            .set_body_json(json!({"message": "Cannot transition status via :run from :running"}));
        Mock::given(any()).respond_with(answer).mount(&server).await;
        gitlab(&server.uri()).report(&status(CommitState::Pending)).await.unwrap();
    }

    fn hook_body(address: &str) -> serde_json::Value {
        json!({
            "url": address, "token": "s3cret", "push_events": true, "tag_push_events": true,
            "merge_requests_events": true, "enable_ssl_verification": true,
        })
    }

    #[tokio::test]
    async fn a_webhook_is_made_once_and_then_brought_in_order() {
        const ADDRESS: &str = "https://podnest.test/api/v1/hooks/git/con_1";
        const HOOKS: &str = "/api/v4/projects/acme%2Fweb%2Fshop/hooks";
        let other = json!({ "id": 3, "url": "https://chat.test/" });
        for (hooks, verb, at) in [
            (json!([other]), "POST", HOOKS.to_owned()),
            (json!([other, { "id": 4, "url": ADDRESS }]), "PUT", format!("{HOOKS}/4")),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path(HOOKS))
                .and(query_param("page", "1"))
                .respond_with(ResponseTemplate::new(200).set_body_json(hooks))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(HOOKS))
                .and(query_param("page", "2"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&server)
                .await;
            Mock::given(method(verb))
                .and(path(at))
                .and(header("private-token", "hunter2"))
                .and(body_json(hook_body(ADDRESS)))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 4 })))
                .expect(1)
                .mount(&server)
                .await;
            gitlab(&server.uri()).make_hook("acme/web/shop", ADDRESS).await.unwrap();
        }
    }

    #[tokio::test]
    async fn gitlab_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let git = gitlab(&server.uri());
        for error in [
            git.repos().await.unwrap_err(),
            git.report(&status(CommitState::Failed)).await.unwrap_err(),
        ] {
            assert!(error.public_message().contains("GitLab"), "{error}");
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[tokio::test]
    async fn the_clone_address_has_the_token() {
        let url = gitlab("https://git.example.com/gl").clone_url("acme/web/shop").await.unwrap();
        assert_eq!(url.expose(), "https://oauth2:hunter2@git.example.com/gl/acme/web/shop.git");
        let git = gitlab("https://gitlab.com");
        for bad in ["shop", "acme/../shop", "acme//shop"] {
            assert!(git.clone_url(bad).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn gitlab_com_is_used_without_an_address() {
        let mut settings = settings("");
        settings.remove("url");
        let git = open::<dyn GitHost>("gitlab", settings).unwrap();
        let url = git.clone_url("acme/shop").await.unwrap();
        assert_eq!(url.expose(), "https://oauth2:hunter2@gitlab.com/acme/shop.git");
    }

    async fn hook(token: Option<&str>, body: &str) -> Result<Option<HookEvent>> {
        let mut headers = HeaderMap::new();
        if let Some(token) = token {
            headers.insert("x-gitlab-token", token.parse().unwrap());
        }
        gitlab("https://gitlab.com").read_hook(&headers, body.as_bytes()).await
    }

    async fn read(body: Value) -> Result<Option<HookEvent>> {
        hook(Some("s3cret"), &body.to_string()).await
    }

    fn push(kind: &str, name: &str, after: &str, checkout: Value) -> Value {
        json!({
            "object_kind": kind,
            "ref": name,
            "after": after,
            "checkout_sha": checkout,
            "user_name": "Ada",
            "project": {"path_with_namespace": "acme/web/shop"},
            "commits": [
                {"id": MAIN, "message": "Older"},
                {"id": NEXT, "message": "Fix cart", "author": {"name": "Grace"}},
            ],
        })
    }

    #[tokio::test]
    async fn a_comment_is_written_once_and_changed() {
        let server = MockServer::start().await;
        let new = (
            ("POST", "/api/v4/projects/acme%2Fweb%2Fshop/merge_requests/7/notes".into()),
            json!({ "body": "Ready" }),
        );
        let change = (
            ("PUT", "/api/v4/projects/acme%2Fweb%2Fshop/merge_requests/7/notes/11".into()),
            json!({ "body": "Removed" }),
        );
        comments(&*gitlab(&server.uri()), &server, "acme/web/shop", [new, change]).await;
    }

    #[tokio::test]
    async fn a_pull_request_is_only_closed_if_it_says_so() {
        let server = MockServer::start().await;
        let place = "/api/v4/projects/acme%2Fweb%2Fshop/merge_requests/7";
        let git = gitlab(&server.uri());
        pulls(&*git, &server, "acme/web/shop", place, ["opened", "merged"], "updated_at").await;
    }

    #[tokio::test]
    async fn a_push_is_read() {
        let event = read(push("push", "refs/heads/feature/next", NEXT, json!(NEXT))).await;
        let expected = Push {
            repo: "acme/web/shop".into(),
            target: PushTarget::Branch("feature/next".into()),
            commit: NEXT.into(),
            message: Some("Fix cart".into()),
            author: Some("Grace".into()),
        };
        assert_eq!(event.unwrap(), Some(HookEvent::Push(expected)));
    }

    #[tokio::test]
    async fn a_tag_push_gives_the_commit_and_not_the_tag_object() {
        let event = read(push("tag_push", "refs/tags/v1", MAIN, json!(NEXT))).await.unwrap();
        assert!(matches!(
            event,
            Some(HookEvent::Push(Push { target: PushTarget::Tag(tag), commit, .. }))
                if tag == "v1" && commit == NEXT
        ));
    }

    #[tokio::test]
    async fn a_deleted_branch_and_other_events_do_nothing() {
        let zeros = "0".repeat(40);
        let deleted = push("push", "refs/heads/old", &zeros, Value::Null);
        assert_eq!(read(deleted).await.unwrap(), None);
        assert_eq!(read(json!({"object_kind": "note"})).await.unwrap(), None);
    }

    fn merge(action: &str, state: &str, source: u64) -> Value {
        json!({
            "object_kind": "merge_request",
            "project": {"path_with_namespace": "acme/web/shop", "default_branch": "trunk"},
            "object_attributes": {
                "iid": 7,
                "title": "New cart",
                "action": action,
                "state": state,
                "source_branch": "cart",
                "target_branch": "main",
                "source_project_id": source,
                "target_project_id": 1,
                "last_commit": {"id": NEXT},
                "source": {"path_with_namespace": "acme/web/shop"},
                "updated_at": "2026-12-31 00:00:01 UTC",
            },
            "changes": {},
        })
    }

    #[tokio::test]
    async fn a_merge_request_is_read() {
        let expected = PullRequest {
            repo: "acme/web/shop".into(),
            number: 7,
            title: "New cart".into(),
            branch: "cart".into(),
            commit: NEXT.into(),
            into: "main".into(),
            from_fork: false,
            open: true,
            author: None,
            from_repo: Some("acme/web/shop".into()),
            changed_at: Some(1_798_675_201_000),
            labels: None,
            relabeled: false,
            main: Some("trunk".into()),
        };
        assert_eq!(
            read(merge("open", "opened", 1)).await.unwrap(),
            Some(HookEvent::PullRequest(expected))
        );
        for (action, state) in [("close", "closed"), ("merge", "merged")] {
            let event = read(merge(action, state, 1)).await.unwrap();
            assert!(matches!(event, Some(HookEvent::PullRequest(p)) if !p.open), "{action}");
        }
        let fork = read(merge("reopen", "opened", 2)).await.unwrap();
        assert!(matches!(fork, Some(HookEvent::PullRequest(p)) if p.from_fork && p.open));
    }

    #[tokio::test]
    async fn a_message_about_a_label_names_all_of_them() {
        let mut body = merge("update", "opened", 1);
        body["object_attributes"]["labels"] = json!([{ "id": 1, "title": "preview" }]);
        body["changes"] =
            json!({ "labels": { "previous": [], "current": [{ "title": "preview" }] } });
        let Some(HookEvent::PullRequest(pull)) = read(body).await.unwrap() else {
            panic!("not read")
        };
        assert!(pull.relabeled && pull.labels.unwrap() == ["preview"]);
    }

    #[tokio::test]
    async fn only_a_change_to_the_code_or_target_updates_a_merge_request() {
        assert_eq!(read(merge("update", "opened", 1)).await.unwrap(), None);
        assert_eq!(read(merge("approved", "opened", 1)).await.unwrap(), None);
        let mut new_code = merge("update", "opened", 1);
        new_code["object_attributes"]["oldrev"] = json!(MAIN);
        assert!(read(new_code).await.unwrap().is_some());
        let mut new_target = merge("update", "opened", 1);
        new_target["changes"] = json!({"target_branch": {"previous": "dev", "current": "main"}});
        assert!(read(new_target).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_message_with_a_wrong_token_is_refused() {
        let body = push("push", "refs/heads/main", NEXT, json!(NEXT)).to_string();
        for token in [None, Some(""), Some("guess"), Some("s3cret2")] {
            assert_eq!(hook(token, &body).await.unwrap_err().code(), "invalid", "{token:?}");
        }
        // Without a secret nothing is accepted.
        let mut settings = settings("https://gitlab.com");
        settings.remove("hook_secret");
        let git = open::<dyn GitHost>("gitlab", settings).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-gitlab-token", "".parse().unwrap());
        assert!(git.read_hook(&headers, body.as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn a_message_that_makes_no_sense_is_refused() {
        let option = push("push", "refs/heads/main", NEXT, json!("--upload-pack=x"));
        for body in ["".into(), "{}".into(), option.to_string()] {
            let error = hook(Some("s3cret"), &body).await.unwrap_err();
            assert_eq!(error.code(), "invalid", "{body}");
        }
    }
}
