//! GitHub, where Podnest works as a GitHub App:
//! <https://docs.github.com/en/apps/creating-github-apps>,
//! <https://docs.github.com/en/webhooks/webhook-events-and-payloads>
//!
//! The app signs in with its private key and gets tokens that last an hour. Each one is only for
//! what it is needed for, such as reading one repository.

mod checks;
mod jobs;

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use aws_lc_rs::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use base64::{
    Engine,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use http::{HeaderMap, header::LOCATION};
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, RequestBuilder};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::{Value, json};
use url::Url;

use super::LabelAnswer;
use super::{
    Branch, Comment, CommitState, CommitStatus, CommitTest, GitHost, HookEvent, JobHost,
    PullAnswer, PullRequest, PullState, Push, PushTarget, Repo, ShownPreview, StartWorkflow,
    Workflow, WorkflowEnd, Written, moment,
};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, set_login},
    network::Reach,
    settings::Read,
    signature,
};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "github",
        name: "GitHub",
        label: Label::Experimental,
        fields: &[
            Field::text("app_id", "App ID", "The number at the top of the app's settings."),
            Field::secret(
                "private_key",
                "Private key",
                "The whole content of the .pem file that GitHub makes in the app's settings, under \
                 Private keys.",
            ),
            Field::secret(
                "hook_secret",
                "Webhook secret",
                "Needed to deploy on a push. The same text as in the app's settings, under Webhook.",
            )
            .optional(),
            Field::text(
                "url",
                "Address",
                "Only for GitHub Enterprise Server, such as https://github.example.com, and for \
                 GitHub Enterprise Cloud at an address of its own, such as https://acme.ghe.com.",
            )
            .optional(),
            Field::text(
                "install_url",
                "Repository choice",
                "Where to choose the repositories that the app may read. Podnest fills it in when \
                 it makes the app for you.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(GitHub::new(settings)?)),
    }
}

pub(super) struct GitHub {
    pub(super) http: Http,
    pub(super) place: Place,
    app_id: Secret,
    key: RsaKeyPair,
    hook_secret: Option<Secret>,
}

/// Where the API and the repositories are.
pub(super) struct Place {
    pub(super) api: Url,
    pub(super) web: Url,
}

impl Place {
    fn new(settings: &Settings) -> Result<Self> {
        if settings.contains_key("url") {
            let web = settings.url("url")?;
            let api = match web.host_str().filter(|host| host.ends_with(OWN_CLOUD)) {
                Some(host) => on_cloud("api", host)?,
                None => join(&web, ["api", "v3"])?,
            };
            return Ok(Self { api, web });
        }
        let fixed = |text| Url::parse(text).expect("a valid address");
        Ok(Self { api: fixed("https://api.github.com"), web: fixed("https://github.com") })
    }
}

/// How the addresses of GitHub Enterprise Cloud with data residency end. It is run by GitHub and
/// works like github.com, with a name of its own for each part:
/// <https://docs.github.com/en/enterprise-cloud@latest/admin/data-residency>
pub(super) const OWN_CLOUD: &str = ".ghe.com";

/// Such as `https://api.acme.ghe.com`.
pub(super) fn on_cloud(part: &str, host: &str) -> Result<Url> {
    Url::parse(&format!("https://{part}.{host}"))
        .map_err(|_| Error::invalid("url", "This is not a valid address."))
}

/// A GitHub App that was just made for this install.
#[derive(Debug)]
pub struct NewApp {
    /// The account it belongs to.
    pub owner: String,
    /// For the provider `github`.
    pub settings: Settings,
}

/// Gets the key of an app that a person just made from a manifest. The code works once, for an hour.
/// `url` is only for GitHub Enterprise Server, and `first_team` is as in `open_with`.
pub async fn finish_app(code: &str, url: Option<&str>, first_team: bool) -> Result<NewApp> {
    let mut settings: Settings =
        url.map(|url| ("url".to_owned(), Secret::from(url))).into_iter().collect();
    let place = Place::new(&settings)?;
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
        return Err(expired());
    }
    let mut hidden = Settings::from([("code".into(), Secret::from(code))]);
    hidden.reach = Reach::new(first_team);
    let http = Http::new("GitHub", &hidden)?;
    let url = join(&place.api, ["app-manifests", code, "conversions"])?;
    let app: AppAnswer = match http.json(versioned(http.post(url))).await {
        Err(Error::NotFound { .. }) => return Err(expired()),
        answer => answer?,
    };
    settings.insert("app_id".into(), Secret::from(app.id.to_string()));
    settings.insert("private_key".into(), app.pem);
    if let Some(secret) = app.webhook_secret {
        settings.insert("hook_secret".into(), secret);
    }
    let install_url = format!("{}/installations/new", app.html_url);
    settings.insert("install_url".into(), install_url.into());
    Ok(NewApp { owner: app.owner.login, settings })
}

fn expired() -> Error {
    Error::invalid("code", "GitHub does not know this code any more. Please connect GitHub again.")
}

fn versioned(request: RequestBuilder) -> RequestBuilder {
    request
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
}

#[derive(Deserialize)]
struct AppAnswer {
    id: u64,
    html_url: String,
    owner: Account,
    pem: Secret,
    webhook_secret: Option<Secret>,
}

#[derive(Deserialize)]
struct Account {
    login: String,
}

#[derive(Deserialize)]
struct Installation {
    id: u64,
    /// Empty if it works.
    suspended_at: Option<String>,
}

#[derive(Deserialize)]
struct TokenAnswer {
    token: Secret,
}

#[derive(Deserialize)]
struct ReposAnswer {
    repositories: Vec<RepoAnswer>,
}

#[derive(Deserialize)]
struct RepoAnswer {
    full_name: String,
    default_branch: Option<String>,
}

#[derive(Deserialize)]
struct BranchAnswer {
    name: String,
    commit: CommitAnswer,
}

#[derive(Deserialize)]
struct CommitAnswer {
    sha: String,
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
    id: String,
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

/// What was edited. The values are the old ones.
#[derive(Deserialize)]
struct Changes {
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
    #[serde(default)]
    labels: Vec<LabelAnswer>,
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

/// GitHub's keys are PKCS#1. PKCS#8 is accepted too, because other programs convert to it.
fn read_key(pem: &Secret) -> Result<RsaKeyPair> {
    let wrong = || {
        Error::invalid(
            "private_key",
            "This is not a private key. Paste the whole content of the .pem file from GitHub.",
        )
    };
    let body = pem
        .expose()
        .split_once("PRIVATE KEY-----")
        .and_then(|(_, rest)| rest.split_once("-----END"))
        .ok_or_else(wrong)?
        .0;
    let body: String = body.split_whitespace().collect();
    let der = BASE64_STANDARD.decode(body).map_err(|_| wrong())?;
    RsaKeyPair::from_der(&der).or_else(|_| RsaKeyPair::from_pkcs8(&der)).map_err(|_| wrong())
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

pub(super) fn split(repo: &str) -> Result<(&str, &str)> {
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
    let mut commit = message.after;
    let target = if let Some(branch) = message.r#ref.strip_prefix("refs/heads/") {
        PushTarget::Branch(branch.to_owned())
    } else if let Some(tag) = message.r#ref.strip_prefix("refs/tags/") {
        // A tag with a message of its own is an object, and `after` names that.
        if let Some(head) = &message.head_commit {
            commit.clone_from(&head.id);
        }
        PushTarget::Tag(tag.to_owned())
    } else {
        return Ok(None);
    };
    if !is_commit(&commit) {
        return Err(unclear());
    }
    let (text, author) = message.head_commit.map_or((None, None), |commit| {
        (commit.message, commit.author.and_then(|author| author.name))
    });
    Ok(Some(HookEvent::Push(Push {
        repo: message.repository.full_name,
        target,
        commit,
        message: text,
        author,
    })))
}

fn pull_request(body: &[u8]) -> Result<Option<HookEvent>> {
    let message: PullRequestMessage = read(body)?;
    let counts = match message.action.as_str() {
        "opened" | "reopened" | "synchronize" | "closed" => true,
        // Another branch to merge into. GitHub does it too, when that branch was merged itself.
        "edited" => message.changes.is_some_and(|changes| changes.base.is_some()),
        "labeled" | "unlabeled" => true,
        // Such as a new reviewer. It changes nothing that is built.
        _ => false,
    };
    if !counts {
        return Ok(None);
    }
    let relabeled = matches!(message.action.as_str(), "labeled" | "unlabeled");
    let PullRequestAnswer { title, state, head, base, user, updated_at, labels } =
        message.pull_request;
    if !is_commit(&head.sha) {
        return Err(unclear());
    }
    let Named { full_name: repo, default_branch: main } = message.repository;
    let from_repo = head.repo.map(|head| head.full_name);
    Ok(Some(HookEvent::PullRequest(PullRequest {
        from_fork: from_repo.as_ref() != Some(&repo),
        repo,
        number: message.number,
        title,
        branch: head.r#ref,
        commit: head.sha,
        into: base.r#ref,
        open: state == "open",
        author: user.map(|user| user.login),
        from_repo,
        changed_at: moment(updated_at.as_deref()),
        labels: Some(labels.into_iter().map(|label| label.name).collect()),
        relabeled,
        main,
    })))
}

fn no_access(owner: &str, name: &str) -> Error {
    let message = format!(
        "{owner}/{name} does not exist at GitHub, or Podnest's app may not read it. Open the app at \
         GitHub, choose Install, and add the repository."
    );
    Error::invalid("repo", message)
}

/// GitHub still knows the old name, and sends to the repository's number. Following that could hand
/// out the code of another repository than the one that a person chose.
fn renamed(owner: &str, name: &str) -> Error {
    let message = format!(
        "{owner}/{name} was renamed or moved at GitHub. Choose it again in the app's settings, under \
         its new name."
    );
    Error::invalid("repo", message)
}

fn suspended(whose: &str) -> Error {
    let message = format!(
        "Podnest's app is suspended at GitHub for {whose}. Open the account's settings at GitHub, \
         then Applications, choose Configure next to the app, and Unsuspend."
    );
    Error::invalid("connection", message)
}

impl GitHub {
    fn new(settings: Settings) -> Result<Self> {
        if settings.contains_key("install_url") {
            settings.url("install_url")?;
        }
        Ok(Self {
            http: Http::new("GitHub", &settings)?,
            place: Place::new(&settings)?,
            app_id: settings.need("app_id")?,
            key: read_key(&settings.need("private_key")?)?,
            hook_secret: settings.optional("hook_secret"),
        })
    }

    /// Proves that the app itself asks. GitHub calls it a JSON Web Token.
    fn proof(&self) -> Result<Secret> {
        let encode = |value: Value| BASE64_URL_SAFE_NO_PAD.encode(value.to_string());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        // A minute in the past, in case the clocks differ. Over 10 minutes in all is refused.
        let claims = json!({
            "iat": now.saturating_sub(60),
            "exp": now + 8 * 60,
            "iss": self.app_id.expose().trim(),
        });
        let head = encode(json!({ "alg": "RS256", "typ": "JWT" }));
        let signed = format!("{head}.{}", encode(claims));
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), signed.as_bytes(), &mut signature)
            .map_err(|_| Error::Internal(anyhow::anyhow!("could not sign for GitHub")))?;
        Ok(format!("{signed}.{}", BASE64_URL_SAFE_NO_PAD.encode(signature)).into())
    }

    pub(super) fn request(
        &self,
        method: Method,
        path: &[&str],
        token: &Secret,
    ) -> Result<RequestBuilder> {
        let url = join(&self.place.api, path.iter().copied())?;
        Ok(versioned(self.http.request(method, url)).bearer_auth(token.expose()))
    }

    /// Every page of a list. Only an empty one says that there is no more.
    async fn all<T: DeserializeOwned, I>(
        &self,
        path: &[&str],
        token: &Secret,
        items: impl Fn(T) -> Vec<I>,
    ) -> Result<Vec<I>> {
        let mut all = Vec::new();
        // The end is a guard against a server that ignores the page number.
        for number in 1..=1000 {
            let request = self
                .request(Method::GET, path, token)?
                .query(&[("per_page", "100".to_owned()), ("page", number.to_string())]);
            let page = items(self.http.json(request).await?);
            if page.is_empty() {
                break;
            }
            all.extend(page);
            self.http.check_shown(number, all.len())?;
        }
        Ok(all)
    }

    /// A token for one hour that may only do what is `wanted`.
    async fn token(&self, installation: u64, wanted: Value) -> Result<Secret> {
        let path = ["app", "installations", &installation.to_string(), "access_tokens"];
        let request = self.request(Method::POST, &path, &self.proof()?)?.json(&wanted);
        Ok(self.http.json::<TokenAnswer>(request).await?.token)
    }

    /// A token for one repository.
    pub(super) async fn token_for(
        &self,
        owner: &str,
        name: &str,
        permissions: Value,
    ) -> Result<Secret> {
        let path = ["repos", owner, name, "installation"];
        let request = self.request(Method::GET, &path, &self.proof()?)?;
        let request = request.build().map_err(|error| self.http.failed(error))?;
        let answer = self.http.ask(request).await?;
        if answer.status().is_redirection()
            && answer
                .headers()
                .get(LOCATION)
                .is_some_and(|to| to.to_str().is_ok_and(|to| to.contains("/repositories/")))
        {
            return Err(renamed(owner, name));
        }
        let installation: Installation = match self.http.read(answer).await {
            Err(Error::NotFound { .. }) => return Err(no_access(owner, name)),
            answer => answer?,
        };
        if installation.suspended_at.is_some() {
            return Err(suspended(owner));
        }
        let wanted = json!({ "repositories": [name], "permissions": permissions });
        self.token(installation.id, wanted).await
    }
}

#[derive(Deserialize)]
struct RepoId {
    id: u64,
}

#[async_trait]
impl GitHost for GitHub {
    async fn repos(&self) -> Result<Vec<Repo>> {
        let own = |page: Vec<Installation>| page;
        let installations = self.all(&["app", "installations"], &self.proof()?, own).await?;
        let (mut repos, mut works, mut refusal) = (Vec::new(), false, None);
        for installation in installations {
            if installation.suspended_at.is_some() {
                refusal.get_or_insert_with(|| suspended("every account that it is installed on"));
                continue;
            }
            let wanted = json!({ "permissions": { "metadata": "read" } });
            let list = |page: ReposAnswer| page.repositories;
            let found = async {
                let token = self.token(installation.id, wanted).await?;
                self.all(&["installation", "repositories"], &token, list).await
            };
            match found.await {
                Ok(found) => {
                    repos.extend(found);
                    self.http.check_shown(1, repos.len())?;
                    works = true;
                }
                // One account says nothing about the others.
                Err(error @ Error::Invalid { .. }) => refusal = Some(error),
                Err(error) => return Err(error),
            }
        }
        if let Some(refusal) = refusal.filter(|_| !works) {
            return Err(refusal);
        }
        let repo = |repo: RepoAnswer| Repo {
            name: repo.full_name,
            default_branch: repo.default_branch.filter(|branch| !branch.is_empty()),
        };
        Ok(repos.into_iter().map(repo).collect())
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>> {
        let (owner, name) = split(repo)?;
        let token = self.token_for(owner, name, json!({ "contents": "read" })).await?;
        let own = |page: Vec<BranchAnswer>| page;
        let branches = self.all(&["repos", owner, name, "branches"], &token, own).await?;
        Ok(branches.into_iter().map(|b| Branch { name: b.name, commit: b.commit.sha }).collect())
    }

    async fn clone_url(&self, repo: &str) -> Result<Secret> {
        let (owner, name) = split(repo)?;
        let token = self.token_for(owner, name, json!({ "contents": "read" })).await?;
        let mut url = join(&self.place.web, [owner, &format!("{name}.git")])?;
        set_login(&mut url, "x-access-token", &token)?;
        Ok(Secret::from(String::from(url)))
    }

    async fn repo_id(&self, repo: &str) -> Result<Option<String>> {
        let (owner, name) = split(repo)?;
        let token = self.token_for(owner, name, json!({ "metadata": "read" })).await?;
        let request = self.request(Method::GET, &["repos", owner, name], &token)?;
        Ok(Some(self.http.json::<RepoId>(request).await?.id.to_string()))
    }

    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>> {
        let secret = self.hook_secret.as_ref().ok_or_else(|| {
            Error::invalid("hook_secret", "Set a hook secret first. Messages without are refused.")
        })?;
        let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
        let signature = header("x-hub-signature-256");
        if !signature.is_some_and(|signature| signature::is_signed(secret, body, signature)) {
            return Err(Error::invalid("signature", "The signature of this message is wrong."));
        }
        match header("x-github-event") {
            Some("push") => push(body),
            Some("pull_request") => pull_request(body),
            _ => Ok(None),
        }
    }

    async fn tests(&self, repo: &str, commit: &str) -> Result<Vec<CommitTest>> {
        self.tests_of(repo, commit).await
    }

    async fn start_workflow(&self, start: &StartWorkflow) -> Result<String> {
        self.start(start).await
    }

    async fn ended_workflow(&self, repo: &str, url: &str) -> Result<Option<WorkflowEnd>> {
        self.ended(repo, url).await
    }

    async fn check_workflow(&self, token: &Secret, audience: &str) -> Result<Workflow> {
        self.check(token, audience).await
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
            // GitHub refuses longer ones.
            "description": status.description.chars().take(140).collect::<String>(),
        });
        if let Some(url) = &status.url {
            body["target_url"] = json!(url);
        }
        let token = self.token_for(owner, name, json!({ "statuses": "write" })).await?;
        let path = ["repos", owner, name, "statuses", &status.commit];
        self.http.send(self.request(Method::POST, &path, &token)?.json(&body)).await.map(drop)
    }

    async fn show_preview(&self, preview: &ShownPreview) -> Result<()> {
        self.show(preview).await
    }

    /// A token is only for a repository with a name, so GitHub is asked for the told one.
    async fn current_name(&self, number: &str, told: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Found {
            id: u64,
            full_name: String,
        }
        let (owner, name) = split(told)?;
        let token = self.token_for(owner, name, json!({ "metadata": "read" })).await?;
        let request = self.request(Method::GET, &["repos", owner, name], &token)?;
        let found: Found = self.http.json(request).await?;
        Ok((found.id.to_string() == number).then_some(found.full_name))
    }

    async fn pull_request(&self, repo: &str, number: u64) -> Result<Option<PullState>> {
        let (owner, name) = split(repo)?;
        let token = self.token_for(owner, name, json!({ "pull_requests": "read" })).await?;
        let path = ["repos", owner, name, "pulls", &number.to_string()];
        let request = self.request(Method::GET, &path, &token)?;
        Ok(self.http.json::<PullAnswer>(request).await?.read())
    }

    async fn comment(&self, comment: &Comment) -> Result<Option<String>> {
        let (owner, name) = split(&comment.repo)?;
        let token = self.token_for(owner, name, json!({ "pull_requests": "write" })).await?;
        // For GitHub, a pull request is an issue too.
        let number = comment.pull_request.to_string();
        let request = match &comment.id {
            Some(id) => {
                let path = ["repos", owner, name, "issues", "comments", id];
                self.request(Method::PATCH, &path, &token)?
            }
            None => {
                let path = ["repos", owner, name, "issues", &number, "comments"];
                self.request(Method::POST, &path, &token)?
            }
        };
        let written: Written =
            self.http.json(request.json(&json!({ "body": comment.text }))).await?;
        Ok(Some(written.id.to_string()))
    }

    fn jobs(&self) -> Option<&dyn JobHost> {
        Some(self)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::LazyLock;

    use aws_lc_rs::{
        encoding::AsDer,
        rsa::KeySize,
        signature::{KeyPair, RSA_PKCS1_2048_8192_SHA256, UnparsedPublicKey},
    };
    use base64::prelude::BASE64_STANDARD;
    use wiremock::{Mock, MockServer, Request, ResponseTemplate, matchers::*};

    use super::*;
    use crate::git::tests::{comments, pulls};
    use crate::{git::Runner, open, signature::sign};

    pub(in crate::git) const MAIN: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
    const NEXT: &str = "d049f6c27a2244e12041955e262a404c7faba355";

    static KEY: LazyLock<RsaKeyPair> =
        LazyLock::new(|| RsaKeyPair::generate(KeySize::Rsa2048).unwrap());

    fn pem(name: &str, der: &[u8]) -> String {
        let text = BASE64_STANDARD.encode(der);
        let lines: Vec<_> =
            text.as_bytes().chunks(64).map(|line| str::from_utf8(line).unwrap()).collect();
        format!("-----BEGIN {name}-----\n{}\n-----END {name}-----\n", lines.join("\n"))
    }

    fn pkcs8() -> Vec<u8> {
        AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&*KEY).unwrap().as_ref().to_vec()
    }

    /// GitHub gives out keys in the older format, which PKCS#8 holds after its first 26 bytes.
    fn key() -> String {
        pem("RSA PRIVATE KEY", &pkcs8()[26..])
    }

    fn settings(address: Option<&str>) -> Settings {
        let mut settings = Settings::from([
            ("app_id".into(), Secret::from("4711")),
            ("private_key".into(), Secret::from(key())),
            ("hook_secret".into(), Secret::from("s3cret")),
        ]);
        if let Some(address) = address {
            settings.insert("url".into(), Secret::from(address));
        }
        settings
    }

    pub(in crate::git) fn github(address: Option<&str>) -> Box<dyn GitHost> {
        open("github", settings(address)).unwrap()
    }

    /// Whether the request is signed by the app itself, as GitHub checks it.
    fn from_the_app(request: &Request) -> bool {
        let header = request.headers.get("authorization").unwrap().to_str().unwrap();
        let Some((signed, signature)) = header
            .strip_prefix("Bearer ")
            .filter(|token| token.matches('.').count() == 2)
            .and_then(|token| token.rsplit_once('.'))
        else {
            return false;
        };
        let decode = |text: &str| BASE64_URL_SAFE_NO_PAD.decode(text).unwrap();
        let public = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, KEY.public_key());
        public.verify(signed.as_bytes(), &decode(signature)).unwrap();
        let claims: serde_json::Value =
            serde_json::from_slice(&decode(signed.split_once('.').unwrap().1)).unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let (from, to) = (claims["iat"].as_u64().unwrap(), claims["exp"].as_u64().unwrap());
        // GitHub refuses more than 10 minutes.
        claims["iss"] == "4711" && from < now && to > now && to - now <= 600
    }

    /// A GitHub where the app is installed on `acme`, which has the repository `acme/shop`.
    pub(in crate::git) async fn stand_in(wanted: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v3/repos/acme/shop/installation"))
            .and(from_the_app)
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 7 })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v3/app/installations/7/access_tokens"))
            .and(from_the_app)
            .and(body_json(wanted))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "token": "ghs_x.y" })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn the_name_that_a_repository_has_now_is_asked_for() {
        let wanted = json!({ "repositories": ["shop"], "permissions": { "metadata": "read" } });
        let server = stand_in(wanted).await;
        Mock::given(method("GET"))
            .and(path("/api/v3/repos/acme/shop"))
            .and(header("authorization", "Bearer ghs_x.y"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 42, "full_name": "acme/shop" })),
            )
            .mount(&server)
            .await;
        let git = github(Some(&server.uri()));
        let name = git.current_name("42", "acme/shop").await.unwrap();
        assert_eq!(name.as_deref(), Some("acme/shop"));
        assert_eq!(git.current_name("43", "acme/shop").await.unwrap(), None);
    }

    async fn pages(server: &MockServer, at: &str, pages: Vec<serde_json::Value>) {
        for (number, body) in pages.into_iter().enumerate() {
            Mock::given(method("GET"))
                .and(path(at))
                .and(query_param("page", (number + 1).to_string()))
                .and(header("authorization", "Bearer ghs_x.y"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(server)
                .await;
        }
    }

    #[tokio::test]
    async fn every_repository_of_every_installation_is_listed() {
        let server = stand_in(json!({ "permissions": { "metadata": "read" } })).await;
        for (page, body) in [("1", json!([{ "id": 7 }])), ("2", json!([]))] {
            Mock::given(method("GET"))
                .and(path("/api/v3/app/installations"))
                .and(query_param("page", page))
                .and(from_the_app)
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        let repo = |name: &str, size: u32| json!({ "full_name": name, "default_branch": "main", "size": size });
        let list = vec![
            json!({ "total_count": 2, "repositories": [repo("acme/shop", 12)] }),
            json!({ "total_count": 2, "repositories": [repo("acme/blog", 3)] }),
            json!({ "total_count": 2, "repositories": [] }),
        ];
        pages(&server, "/api/v3/installation/repositories", list).await;
        let main = Some("main".to_owned());
        assert_eq!(
            github(Some(&server.uri())).repos().await.unwrap(),
            [
                Repo { name: "acme/shop".into(), default_branch: main.clone() },
                Repo { name: "acme/blog".into(), default_branch: main },
            ]
        );
    }

    /// The app is on two accounts. Gives the answer to the question for all repositories.
    async fn repos_of_two(installations: serde_json::Value, second: u16) -> Result<Vec<Repo>> {
        let server = stand_in(json!({ "permissions": { "metadata": "read" } })).await;
        for (page, body) in [("1", installations), ("2", json!([]))] {
            Mock::given(path("/api/v3/app/installations"))
                .and(query_param("page", page))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        Mock::given(path("/api/v3/app/installations/8/access_tokens"))
            .respond_with(ResponseTemplate::new(second).set_body_json(json!({ "message": "no" })))
            .mount(&server)
            .await;
        let shop = json!({ "repositories": [{ "full_name": "acme/shop" }] });
        let list = vec![shop, json!({ "repositories": [] })];
        pages(&server, "/api/v3/installation/repositories", list).await;
        github(Some(&server.uri())).repos().await
    }

    #[tokio::test]
    async fn a_list_of_short_items_has_an_end() {
        let server = stand_in(json!({ "permissions": { "metadata": "read" } })).await;
        for (page, body) in [("1", json!(vec![json!({ "id": 7 }); 9])), ("2", json!([]))] {
            Mock::given(path("/api/v3/app/installations"))
                .and(query_param("page", page))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        // Each account has an end, but all of them together are too many.
        let many = vec![json!({ "full_name": "" }); 20_000];
        let list = vec![json!({ "repositories": many }), json!({ "repositories": [] })];
        pages(&server, "/api/v3/installation/repositories", list).await;
        let error = github(Some(&server.uri())).repos().await.unwrap_err();
        assert!(error.public_message().contains("too long"), "{error}");
        let asked = server.received_requests().await.unwrap();
        let tokens = asked.iter().filter(|asked| asked.url.path().ends_with("access_tokens"));
        assert_eq!(tokens.count(), 3);
    }

    #[tokio::test]
    async fn an_account_that_refuses_does_not_hide_the_others() {
        let paused = json!({ "id": 8, "suspended_at": "2026-12-01T00:00:00Z" });
        let works = json!({ "id": 7, "suspended_at": null });
        for second in [paused.clone(), json!({ "id": 8 })] {
            let repos = repos_of_two(json!([second, works]), 403).await.unwrap();
            assert_eq!(repos.len(), 1);
            assert_eq!(repos[0].name, "acme/shop");
        }
        // Half a list would look like the whole one.
        let error = repos_of_two(json!([works, { "id": 8 }]), 502).await.unwrap_err();
        assert!(error.public_message().contains("answered"), "{error}");
        let error = repos_of_two(json!([{ "id": 8 }]), 403).await.unwrap_err();
        assert!(error.public_message().contains("sign-in details"), "{error}");
        let error = repos_of_two(json!([paused]), 403).await.unwrap_err();
        assert!(error.public_message().contains("suspended"), "{error}");
        assert!(repos_of_two(json!([]), 403).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_suspended_app_is_explained_when_a_repository_is_read() {
        let server = MockServer::start().await;
        let answer = json!({ "id": 7, "suspended_at": "2026-12-01T00:00:00Z" });
        Mock::given(path("/api/v3/repos/acme/shop/installation"))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .mount(&server)
            .await;
        let error = github(Some(&server.uri())).clone_url("acme/shop").await.unwrap_err();
        assert!(error.public_message().contains("suspended"), "{error}");
    }

    #[tokio::test]
    async fn branches_are_listed_with_their_commits() {
        let wanted = json!({ "repositories": ["shop"], "permissions": { "contents": "read" } });
        let server = stand_in(wanted).await;
        let list = vec![
            json!([{ "name": "main", "commit": { "sha": MAIN } }]),
            json!([{ "name": "feature/next", "commit": { "sha": NEXT } }]),
            json!([]),
        ];
        pages(&server, "/api/v3/repos/acme/shop/branches", list).await;
        let git = github(Some(&server.uri()));
        assert_eq!(
            git.branches("acme/shop").await.unwrap(),
            [
                Branch { name: "main".into(), commit: MAIN.into() },
                Branch { name: "feature/next".into(), commit: NEXT.into() },
            ]
        );
        assert_eq!(git.branches("acme/other").await.unwrap_err().code(), "invalid");
    }

    #[tokio::test]
    async fn a_clone_address_can_only_read_one_repository() {
        let wanted = json!({ "repositories": ["shop"], "permissions": { "contents": "read" } });
        let server = stand_in(wanted).await;
        let git = github(Some(&server.uri()));
        let url = git.clone_url("acme/shop").await.unwrap();
        let host = server.uri().replace("http://", "");
        let login = "x%2Daccess%2Dtoken:ghs%5Fx%2Ey";
        assert_eq!(url.expose(), format!("http://{login}@{host}/acme/shop.git"));
        for bad in ["acme", "acme/shop/more", "../shop", "acme/"] {
            assert!(git.clone_url(bad).await.is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_repository_without_the_app_is_explained() {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" }));
        Mock::given(any()).respond_with(answer).mount(&server).await;
        let error = github(Some(&server.uri())).clone_url("acme/shop").await.unwrap_err();
        assert!(error.public_message().contains("acme/shop"), "{error}");
        assert!(error.public_message().contains("Install"), "{error}");
    }

    #[tokio::test]
    async fn a_renamed_repository_is_explained() {
        // GitHub's own way to say it: the same question, with the repository's number.
        let renamed =
            |server: &MockServer| format!("{}/api/v3/repositories/42/installation", server.uri());
        // Such as a server that wants https.
        let elsewhere = |_: &MockServer| {
            "https://github.example.com/api/v3/repos/acme/old/installation".to_owned()
        };
        for (to, words) in [
            (
                &renamed as &dyn Fn(&MockServer) -> String,
                ["acme/old was renamed or moved", "Choose it again"],
            ),
            (&elsewhere, ["another address", "final address"]),
        ] {
            let server = MockServer::start().await;
            let answer = ResponseTemplate::new(301).insert_header("location", to(&server));
            Mock::given(path("/api/v3/repos/acme/old/installation"))
                .respond_with(answer)
                .expect(1)
                .mount(&server)
                .await;
            let error = github(Some(&server.uri())).clone_url("acme/old").await.unwrap_err();
            let message = error.public_message();
            assert!(words.iter().all(|word| message.contains(word)), "{message}");
        }
    }

    #[test]
    fn the_api_is_where_each_kind_of_github_has_it() {
        for (address, api, web) in [
            (None, "https://api.github.com/", "https://github.com/"),
            (Some("https://acme.ghe.com"), "https://api.acme.ghe.com/", "https://acme.ghe.com/"),
            (
                Some("https://github.example.com"),
                "https://github.example.com/api/v3",
                "https://github.example.com/",
            ),
            (
                Some("https://ghe.com.example.com"),
                "https://ghe.com.example.com/api/v3",
                "https://ghe.com.example.com/",
            ),
        ] {
            let place = Place::new(&settings(address)).unwrap();
            assert_eq!((place.api.as_str(), place.web.as_str()), (api, web));
        }
    }

    #[tokio::test]
    async fn a_state_is_shown_next_to_the_commit() {
        let wanted = json!({ "repositories": ["shop"], "permissions": { "statuses": "write" } });
        let server = stand_in(wanted).await;
        Mock::given(method("POST"))
            .and(path(format!("/api/v3/repos/acme/shop/statuses/{MAIN}")))
            .and(header("authorization", "Bearer ghs_x.y"))
            .and(body_json(json!({
                "state": "failure", "context": "podnest/shop",
                "description": "ä".repeat(140), "target_url": "https://podnest.test/d/1",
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
            // GitHub takes at most 140 characters.
            description: "ä".repeat(200),
            url: Some("https://podnest.test/d/1".into()),
        };
        github(Some(&server.uri())).report(&status).await.unwrap();
    }

    #[test]
    fn a_wrong_key_is_noticed_when_it_is_saved() {
        let mut settings = settings(None);
        // Both formats work, also if a form turned the lines into one.
        for good in [key(), pem("PRIVATE KEY", &pkcs8()), key().replace('\n', " ")] {
            settings.insert("private_key".into(), Secret::from(good));
            assert!(open::<dyn GitHost>("github", settings.clone()).is_ok());
        }
        for bad in ["hunter2", "-----BEGIN RSA PRIVATE KEY-----\naHVudGVyMg==\n"] {
            settings.insert("private_key".into(), Secret::from(bad));
            let error = open::<dyn GitHost>("github", settings.clone()).err().unwrap();
            assert!(matches!(&error, Error::Invalid { field, .. } if field == "private_key"));
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    async fn hook(event: &str, body: &str, signature: Option<&str>) -> Result<Option<HookEvent>> {
        let mut headers = HeaderMap::new();
        headers.insert("x-github-event", event.parse().unwrap());
        if let Some(signature) = signature {
            headers.insert("x-hub-signature-256", signature.parse().unwrap());
        }
        github(None).read_hook(&headers, body.as_bytes()).await
    }

    async fn signed(event: &str, body: &serde_json::Value) -> Result<Option<HookEvent>> {
        let body = body.to_string();
        hook(event, &body, Some(&sign(&Secret::from("s3cret"), body.as_bytes()))).await
    }

    fn push(r#ref: &str, after: &str) -> serde_json::Value {
        json!({
            "ref": r#ref, "after": after, "repository": { "full_name": "acme/shop" },
            "head_commit": { "id": NEXT, "message": "Fix cart", "author": { "name": "Ada" } },
        })
    }

    #[tokio::test]
    async fn a_comment_is_written_once_and_changed() {
        let server = stand_in(
            json!({ "repositories": ["shop"], "permissions": { "pull_requests": "write" } }),
        )
        .await;
        let new = (
            ("POST", "/api/v3/repos/acme/shop/issues/7/comments".into()),
            json!({ "body": "Ready" }),
        );
        let change = (
            ("PATCH", "/api/v3/repos/acme/shop/issues/comments/11".into()),
            json!({ "body": "Removed" }),
        );
        comments(&*github(Some(&server.uri())), &server, "acme/shop", [new, change]).await;
    }

    #[tokio::test]
    async fn a_pull_request_is_only_closed_if_it_says_so() {
        let wanted =
            json!({ "repositories": ["shop"], "permissions": { "pull_requests": "read" } });
        let server = stand_in(wanted).await;
        let place = "/api/v3/repos/acme/shop/pulls/7";
        let git = github(Some(&server.uri()));
        pulls(&*git, &server, "acme/shop", place, ["open", "closed"], "updated_at").await;
    }

    #[tokio::test]
    async fn a_push_is_read() {
        let expected = |target| Push {
            repo: "acme/shop".into(),
            target,
            commit: NEXT.into(),
            message: Some("Fix cart".into()),
            author: Some("Ada".into()),
        };
        let read = signed("push", &push("refs/heads/feature/next", NEXT)).await.unwrap();
        let branch = PushTarget::Branch("feature/next".into());
        assert_eq!(read, Some(HookEvent::Push(expected(branch))));
        // For a tag with a message, `after` is the tag itself and not the commit.
        let read = signed("push", &push("refs/tags/v1", MAIN)).await.unwrap();
        assert_eq!(read, Some(HookEvent::Push(expected(PushTarget::Tag("v1".into())))));
    }

    fn pull_request(action: &str, state: &str, head_repo: serde_json::Value) -> serde_json::Value {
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
    }

    #[tokio::test]
    async fn a_pull_request_is_read() {
        let own = json!({ "full_name": "acme/shop" });
        let expected = |from_repo: Option<&str>, open| {
            Some(HookEvent::PullRequest(PullRequest {
                repo: "acme/shop".into(),
                number: 7,
                title: "Add search".into(),
                branch: "search".into(),
                commit: NEXT.into(),
                into: "main".into(),
                from_fork: from_repo != Some("acme/shop"),
                open,
                author: Some("ada".into()),
                from_repo: from_repo.map(str::to_owned),
                changed_at: Some(1_798_675_201_000),
                labels: Some(Vec::new()),
                relabeled: false,
                main: Some("trunk".into()),
            }))
        };
        // A deleted fork has no repository any more.
        let fork = json!({ "full_name": "eve/shop" });
        for (action, state, head, read) in [
            ("synchronize", "open", own.clone(), expected(Some("acme/shop"), true)),
            ("closed", "closed", own, expected(Some("acme/shop"), false)),
            ("opened", "open", fork, expected(Some("eve/shop"), true)),
            ("opened", "open", json!(null), expected(None, true)),
            ("assigned", "open", json!(null), None),
        ] {
            let body = pull_request(action, state, head);
            assert_eq!(signed("pull_request", &body).await.unwrap(), read, "{action}");
        }
    }

    #[tokio::test]
    async fn a_message_about_a_label_names_all_of_them() {
        let mut body = pull_request("labeled", "open", json!({ "full_name": "acme/shop" }));
        body["pull_request"]["labels"] = json!([{ "id": 1, "name": "bug" }, { "name": "preview" }]);
        for (action, relabeled) in [("labeled", true), ("unlabeled", true), ("opened", false)] {
            body["action"] = json!(action);
            let read = signed("pull_request", &body).await.unwrap();
            let Some(HookEvent::PullRequest(pull)) = read else { panic!("not read: {body}") };
            assert_eq!(pull.relabeled, relabeled, "{action}");
            assert_eq!(pull.labels.unwrap(), ["bug", "preview"]);
        }
    }

    #[tokio::test]
    async fn another_target_branch_counts_and_another_title_does_not() {
        let mut body = pull_request("edited", "open", json!({ "full_name": "acme/shop" }));
        for changes in [json!({ "title": { "from": "Search" } }), json!({}), json!(null)] {
            body["changes"] = changes;
            assert_eq!(signed("pull_request", &body).await.unwrap(), None, "{body}");
        }
        body["changes"] =
            json!({ "base": { "ref": { "from": "lower" }, "sha": { "from": MAIN } } });
        let read = signed("pull_request", &body).await.unwrap();
        let Some(HookEvent::PullRequest(pull)) = read else { panic!("not read") };
        assert!(pull.into == "main" && pull.open && pull.commit == NEXT, "{pull:?}");
    }

    #[tokio::test]
    async fn other_messages_do_nothing() {
        for event in ["ping", "installation", "issue_comment"] {
            assert_eq!(signed(event, &json!({})).await.unwrap(), None);
        }
        let deleted = json!({
            "ref": "refs/heads/old", "after": "0".repeat(40), "head_commit": null,
            "repository": { "full_name": "acme/shop" },
        });
        assert_eq!(signed("push", &deleted).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_message_that_makes_no_sense_is_refused() {
        let mut head = pull_request("opened", "open", json!(null));
        head["pull_request"]["head"]["sha"] = json!("-x");
        let option = json!({
            "ref": "refs/heads/main", "after": "--upload-pack=x",
            "repository": { "full_name": "acme/shop" },
        });
        for (event, body) in [("push", json!({})), ("push", option), ("pull_request", head)] {
            assert_eq!(signed(event, &body).await.unwrap_err().code(), "invalid", "{body}");
        }
    }

    #[tokio::test]
    async fn a_message_from_somebody_else_is_refused() {
        let body = push("refs/heads/main", NEXT).to_string();
        let guess = sign(&Secret::from("guess"), body.as_bytes());
        for signature in [None, Some(&*guess)] {
            assert!(hook("push", &body, signature).await.is_err());
        }
        // Without a secret nothing is accepted.
        let mut settings = settings(None);
        settings.remove("hook_secret");
        let git = open::<dyn GitHost>("github", settings).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-github-event", "push".parse().unwrap());
        let empty = sign(&Secret::from(""), body.as_bytes());
        headers.insert("x-hub-signature-256", empty.parse().unwrap());
        assert!(git.read_hook(&headers, body.as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn only_waiting_jobs_of_the_repository_itself_are_listed() {
        let wanted = json!({
            "repositories": ["shop"],
            "permissions": { "actions": "read", "administration": "write" },
        });
        let server = stand_in(wanted).await;
        let run = |id: u32, from: serde_json::Value| json!({ "id": id, "head_repository": from });
        let own = json!({ "full_name": "Acme/shop" });
        let job = |id: u32, status: &str| json!({ "id": id, "status": status, "labels": ["x"] });
        // More strangers than are looked at, and all of them have waited longer.
        let strangers = (100..150).map(|id| run(id, json!({ "full_name": "evil/shop" })));
        let mut queued = vec![run(1, own.clone()), run(3, json!(null))];
        queued.extend(strangers);
        for (state, runs) in
            [("queued", json!(queued)), ("in_progress", json!([run(4, own.clone()), run(1, own)]))]
        {
            Mock::given(method("GET"))
                .and(path("/api/v3/repos/acme/shop/actions/runs"))
                .and(query_param("status", state))
                .and(header("authorization", "Bearer ghs_x.y"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "workflow_runs": runs })),
                )
                .mount(&server)
                .await;
        }
        for (run, jobs) in [
            (1, json!([job(11, "queued"), job(12, "queued")])),
            (4, json!([job(41, "completed"), job(42, "in_progress"), job(43, "queued")])),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("/api/v3/repos/acme/shop/actions/runs/{run}/jobs")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "jobs": jobs })))
                .mount(&server)
                .await;
        }
        let host = github(Some(&server.uri()));
        let waiting = host.jobs().unwrap().waiting("acme/shop").await.unwrap();
        let waiting: Vec<_> = waiting.iter().map(|job| job.id).collect();
        assert_eq!(waiting, [11, 12, 43]);
    }

    #[tokio::test]
    async fn a_runner_is_added_and_removed() {
        let wanted = json!({
            "repositories": ["shop"],
            "permissions": { "actions": "read", "administration": "write" },
        });
        let server = stand_in(wanted).await;
        let runners = "/api/v3/repos/acme/shop/actions/runners";
        Mock::given(method("POST"))
            .and(path(format!("{runners}/generate-jitconfig")))
            .and(body_json(json!({ "name": "ci-1", "runner_group_id": 1, "labels": ["podnest"] })))
            .respond_with(ResponseTemplate::new(201).set_body_json(
                json!({ "runner": { "id": 23, "name": "ci-1" }, "encoded_jit_config": "c2VjcmV0" }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let there = json!({ "total_count": 1, "runners": [
            { "id": 23, "name": "ci-1", "busy": true, "status": "online" },
        ] });
        pages(&server, runners, vec![there, json!({ "total_count": 1, "runners": [] })]).await;
        for (id, status) in [(23, 204), (24, 404)] {
            Mock::given(method("DELETE"))
                .and(path(format!("{runners}/{id}")))
                .respond_with(ResponseTemplate::new(status))
                .expect(1)
                .mount(&server)
                .await;
        }
        let host = github(Some(&server.uri()));
        let jobs = host.jobs().unwrap();
        let new = jobs.add_runner("acme/shop", "ci-1", &["podnest".into()]).await.unwrap();
        assert_eq!((new.id, new.config.expose()), (23, "c2VjcmV0"));
        assert!(!format!("{new:?}").contains("c2Vj"));
        let runner = Runner { id: 23, name: "ci-1".into(), busy: true };
        assert_eq!(jobs.runners("acme/shop").await.unwrap(), [runner]);
        jobs.remove_runner("acme/shop", 23).await.unwrap();
        // It ended by itself.
        jobs.remove_runner("acme/shop", 24).await.unwrap();
        assert!(jobs.waiting("no-owner").await.is_err());
    }

    #[tokio::test]
    async fn an_app_without_the_permission_says_what_to_do() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 7 })))
            .mount(&server)
            .await;
        let refusal = "The permissions requested are not granted to this installation.";
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(422).set_body_json(json!({ "message": refusal })))
            .mount(&server)
            .await;
        let error = github(Some(&server.uri())).jobs().unwrap().runners("acme/shop").await;
        let message = error.unwrap_err().public_message();
        assert!(message.contains("Administration"), "{message}");
    }

    #[tokio::test]
    async fn github_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let error = github(Some(&server.uri())).repos().await.unwrap_err();
        assert!(error.public_message().contains("GitHub"), "{error}");
        assert!(!format!("{error:?}").contains("PRIVATE KEY"));
    }

    #[tokio::test]
    async fn a_new_app_is_fetched_with_its_code() {
        let server = MockServer::start().await;
        let answer = json!({
            "id": 4711, "slug": "podnest-acme", "name": "Podnest acme", "pem": key(),
            "webhook_secret": "s3cret", "client_id": "Iv1.x", "client_secret": "unused",
            "html_url": "https://github.com/apps/podnest-acme", "owner": { "login": "acme" },
        });
        Mock::given(method("POST"))
            .and(path("/api/v3/app-manifests/c0de/conversions"))
            .respond_with(ResponseTemplate::new(201).set_body_json(answer))
            .mount(&server)
            .await;
        let app = finish_app("c0de", Some(&server.uri()), true).await.unwrap();
        assert_eq!(app.owner, "acme");
        let mut expected = settings(Some(&server.uri()));
        let install = "https://github.com/apps/podnest-acme/installations/new";
        expected.insert("install_url".into(), Secret::from(install));
        assert_eq!(*app.settings, *expected);
        assert!(open::<dyn GitHost>("github", app.settings.clone()).is_ok());
        // The dashboard shows it as a link.
        expected.insert("install_url".into(), Secret::from("javascript:alert(1)"));
        assert!(open::<dyn GitHost>("github", expected).is_err());
        assert!(!format!("{app:?}").contains("s3cret"));
        // The code comes from a browser.
        for bad in ["", "..", "a/b", "a?b"] {
            assert!(finish_app(bad, Some(&server.uri()), true).await.is_err(), "{bad}");
        }
        assert_eq!(
            finish_app("old", Some(&server.uri()), true).await.unwrap_err().code(),
            "invalid"
        );
    }
}
