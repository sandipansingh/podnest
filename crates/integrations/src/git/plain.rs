//! One repository at any `https` address, with Git's own protocol and nothing else:
//! <https://git-scm.com/docs/gitprotocol-http>
//!
//! Its messages are the part of GitHub's push message that most hosts and scripts can send: `ref`,
//! `after` and, if known, `head_commit`, signed in the header `X-Hub-Signature-256`.

use std::str;

use async_trait::async_trait;
use http::HeaderMap;
use podnest_core::{Error, Result, Secret};
use serde::Deserialize;
use url::Url;

use super::{Branch, CommitStatus, GitHost, HookEvent, Push, PushTarget, Repo};
use crate::{
    Field, Label, Provider, Settings,
    http::{Http, join, set_login},
    settings::Read,
    signature,
};

inventory::submit! {
    Provider::<dyn GitHost> {
        id: "plain",
        name: "Any Git address",
        label: Label::Stable,
        fields: &[
            Field::text("url", "Address", "Such as https://git.example.com/acme/shop.git."),
            Field::text("username", "User name", "Only for a private repository.").optional(),
            Field::secret("password", "Password or token", "Only for a private repository.")
                .optional(),
            Field::secret(
                "hook_secret",
                "Hook secret",
                "Needed to deploy on a push. The sender signs its messages with it, in the header \
                 X-Hub-Signature-256.",
            )
            .optional(),
        ],
        open: |settings| Ok(Box::new(Plain::new(settings)?)),
    }
}

struct Plain {
    http: Http,
    url: Url,
    repo: String,
    username: Option<Secret>,
    password: Option<Secret>,
    hook_secret: Option<Secret>,
}

/// Large projects have hundreds of thousands of branches, tags and pull requests.
const MOST_REFS: usize = 64 * 1024 * 1024;

/// What a Git server says about itself: each name with its commit, and what `HEAD` points to.
struct Refs {
    commits: Vec<(String, String)>,
    head: Option<String>,
}

#[derive(Deserialize)]
struct PushMessage {
    r#ref: String,
    after: String,
    head_commit: Option<HeadCommit>,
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

impl Plain {
    fn new(settings: Settings) -> Result<Self> {
        let url = settings.url("url")?;
        let path = url.path().trim_matches('/');
        let repo = path.strip_suffix(".git").unwrap_or(path).to_owned();
        if repo.is_empty() {
            return Err(Error::invalid("url", "This address has no repository in it."));
        }
        Ok(Self {
            http: Http::new("Git server", &settings)?,
            url,
            repo,
            username: settings.optional("username"),
            password: settings.optional("password"),
            hook_secret: settings.optional("hook_secret"),
        })
    }

    fn check_repo(&self, repo: &str) -> Result<()> {
        if repo == self.repo { Ok(()) } else { Err(Error::not_found("repository")) }
    }

    fn username(&self) -> &str {
        // Hosts that take a token as the password mostly ignore the name, but want one.
        self.username.as_ref().map_or("git", Secret::expose)
    }

    async fn refs(&self) -> Result<Refs> {
        let mut request = self
            .http
            .get(join(&self.url, ["info", "refs"])?)
            .query(&[("service", "git-upload-pack")]);
        if let Some(password) = &self.password {
            request = request.basic_auth(self.username(), Some(password.expose()));
        }
        let answer = match self.http.send(request).await {
            Err(Error::NotFound { .. }) => return Err(Error::not_found("repository")),
            answer => answer?,
        };
        let body = self.http.up_to(answer, MOST_REFS).await?;
        read_refs(&body).ok_or_else(|| self.http.error("did not answer like a Git server."))
    }
}

/// Reads one packet: four hex digits with its length, then the text. A length of 0 ends a section.
fn packet<'a>(rest: &mut &'a [u8]) -> Option<Option<&'a str>> {
    let length = usize::from_str_radix(str::from_utf8(rest.get(..4)?).ok()?, 16).ok()?;
    if length == 0 {
        *rest = &rest[4..];
        return Some(None);
    }
    let text = str::from_utf8(rest.get(4..length)?).ok()?;
    *rest = &rest[length..];
    Some(Some(text.trim_end_matches('\n')))
}

fn read_refs(mut body: &[u8]) -> Option<Refs> {
    if packet(&mut body)?? != "# service=git-upload-pack" || packet(&mut body)?.is_some() {
        return None;
    }
    let mut refs = Refs { commits: Vec::new(), head: None };
    while let Some(line) = packet(&mut body)? {
        // The first line also lists what the server can do.
        let (line, abilities) = line.split_once('\0').unwrap_or((line, ""));
        if let Some(head) = abilities.split(' ').find_map(|a| a.strip_prefix("symref=HEAD:")) {
            refs.head = Some(head.to_owned());
        }
        let (commit, name) = line.split_once(' ')?;
        refs.commits.push((name.to_owned(), commit.to_owned()));
    }
    Some(refs)
}

fn is_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[async_trait]
impl GitHost for Plain {
    async fn repos(&self) -> Result<Vec<Repo>> {
        let refs = self.refs().await?;
        let default_branch =
            refs.head.and_then(|head| head.strip_prefix("refs/heads/").map(str::to_owned));
        Ok(vec![Repo { name: self.repo.clone(), default_branch }])
    }

    async fn branches(&self, repo: &str) -> Result<Vec<Branch>> {
        self.check_repo(repo)?;
        let branch = |(name, commit): (String, String)| {
            Some(Branch { name: name.strip_prefix("refs/heads/")?.to_owned(), commit })
        };
        Ok(self.refs().await?.commits.into_iter().filter_map(branch).collect())
    }

    async fn clone_url(&self, repo: &str) -> Result<Secret> {
        self.check_repo(repo)?;
        let mut url = self.url.clone();
        if let Some(password) = &self.password {
            set_login(&mut url, self.username(), password)?;
        }
        Ok(Secret::from(String::from(url)))
    }

    async fn read_hook(&self, headers: &HeaderMap, body: &[u8]) -> Result<Option<HookEvent>> {
        let secret = self.hook_secret.as_ref().ok_or_else(|| {
            Error::invalid("hook_secret", "Set a hook secret first. Messages without are refused.")
        })?;
        let signature = headers.get("x-hub-signature-256").and_then(|value| value.to_str().ok());
        if !signature.is_some_and(|signature| signature::is_signed(secret, body, signature)) {
            return Err(Error::invalid("signature", "The signature of this message is wrong."));
        }
        let unclear = || Error::invalid("body", "This message is not a push.");
        let message: PushMessage = serde_json::from_slice(body).map_err(|_| unclear())?;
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
            repo: self.repo.clone(),
            target,
            commit: message.after,
            message: text,
            author,
        })))
    }

    async fn report(&self, _status: &CommitStatus) -> Result<()> {
        // Git itself has no place for it.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{open, signature::sign};

    const MAIN: &str = "95dcfa3633004da0049d3d0fa03f80589cbcaf31";
    const NEXT: &str = "d049f6c27a2244e12041955e262a404c7faba355";

    fn plain(address: &str) -> Box<dyn GitHost> {
        let settings = Settings::from([
            ("url".into(), Secret::from(address)),
            ("username".into(), Secret::from("me")),
            ("password".into(), Secret::from("hunter2")),
            ("hook_secret".into(), Secret::from("s3cret")),
        ]);
        open("plain", settings).unwrap()
    }

    fn packet(text: &str) -> String {
        format!("{:04x}{text}", text.len() + 4)
    }

    async fn git_server(refs: &[String]) -> MockServer {
        let server = MockServer::start().await;
        let refs: String = refs.iter().map(|r| packet(r)).collect();
        let body = format!("{}0000{refs}0000", packet("# service=git-upload-pack\n"));
        Mock::given(method("GET"))
            .and(path("/acme/shop.git/info/refs"))
            .and(query_param("service", "git-upload-pack"))
            .and(basic_auth("me", "hunter2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_raw(body, "application/x-git-upload-pack-advertisement"),
            )
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn plain_works_against_a_stand_in() {
        let server = git_server(&[
            format!("{MAIN} HEAD\0multi_ack symref=HEAD:refs/heads/main agent=git/2\n"),
            format!("{NEXT} refs/heads/feature/next\n"),
            format!("{MAIN} refs/heads/main\n"),
            format!("{NEXT} refs/tags/v1.0\n"),
        ])
        .await;
        let git = plain(&format!("{}/acme/shop.git", server.uri()));
        let repo = Repo { name: "acme/shop".into(), default_branch: Some("main".into()) };
        assert_eq!(git.repos().await.unwrap(), [repo]);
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
    async fn an_empty_repository_has_no_branches() {
        let none = "0".repeat(40);
        let server = git_server(&[format!("{none} capabilities^{{}}\0multi_ack\n")]).await;
        let git = plain(&format!("{}/acme/shop.git", server.uri()));
        assert_eq!(git.repos().await.unwrap()[0].default_branch, None);
        assert!(git.branches("acme/shop").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_git_is_an_error() {
        let server = MockServer::start().await;
        for body in ["<html>Sign in</html>", "", "zzzz", "0003", "00ffshort", "001e# s\u{e4}"] {
            server.reset().await;
            let answer = ResponseTemplate::new(200).set_body_string(body);
            Mock::given(any()).respond_with(answer).mount(&server).await;
            let git = plain(&format!("{}/acme/shop.git", server.uri()));
            let error = git.repos().await.unwrap_err();
            assert!(error.public_message().contains("Git"), "{body:?}: {error}");
        }
    }

    #[tokio::test]
    async fn the_clone_address_has_the_password() {
        let git = plain("https://git.example.com/acme/shop.git");
        let url = git.clone_url("acme/shop").await.unwrap();
        assert_eq!(url.expose(), "https://me:hunter2@git.example.com/acme/shop.git");
        assert!(git.clone_url("acme/other").await.is_err());
    }

    #[test]
    fn an_address_that_is_not_https_is_explained() {
        let settings = Settings::from([("url".into(), Secret::from("git@github.com:acme/shop"))]);
        let error = open::<dyn GitHost>("plain", settings).err().unwrap();
        assert!(error.public_message().contains("https://"), "{error}");
    }

    async fn hook(body: &str, signature: Option<&str>) -> Result<Option<HookEvent>> {
        let mut headers = HeaderMap::new();
        if let Some(signature) = signature {
            headers.insert("x-hub-signature-256", signature.parse().unwrap());
        }
        plain("https://git.example.com/acme/shop.git").read_hook(&headers, body.as_bytes()).await
    }

    async fn signed(body: &str) -> Result<Option<HookEvent>> {
        hook(body, Some(&sign(&Secret::from("s3cret"), body.as_bytes()))).await
    }

    #[tokio::test]
    async fn a_push_is_read() {
        let body = format!(
            r#"{{"ref":"refs/heads/feature/next","after":"{NEXT}",
                "head_commit":{{"message":"Fix cart","author":{{"name":"Ada"}}}}}}"#
        );
        let push = Push {
            repo: "acme/shop".into(),
            target: PushTarget::Branch("feature/next".into()),
            commit: NEXT.into(),
            message: Some("Fix cart".into()),
            author: Some("Ada".into()),
        };
        assert_eq!(signed(&body).await.unwrap(), Some(HookEvent::Push(push)));
        let tag = format!(r#"{{"ref":"refs/tags/v1","after":"{NEXT}"}}"#);
        assert!(matches!(
            signed(&tag).await.unwrap(),
            Some(HookEvent::Push(Push { target: PushTarget::Tag(tag), .. })) if tag == "v1"
        ));
    }

    #[tokio::test]
    async fn a_deleted_branch_does_nothing() {
        let body = format!(r#"{{"ref":"refs/heads/old","after":"{}"}}"#, "0".repeat(40));
        assert_eq!(signed(&body).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_push_that_makes_no_sense_is_refused() {
        for body in ["", "{}", r#"{"ref":"refs/heads/main","after":"--upload-pack=x"}"#] {
            assert_eq!(signed(body).await.unwrap_err().code(), "invalid", "{body}");
        }
    }

    #[tokio::test]
    async fn a_message_from_somebody_else_is_refused() {
        let body = format!(r#"{{"ref":"refs/heads/main","after":"{NEXT}"}}"#);
        assert!(hook(&body, None).await.is_err());
        let wrong = sign(&Secret::from("guess"), body.as_bytes());
        assert!(hook(&body, Some(&wrong)).await.is_err());

        // Without a secret nobody can prove anything, so nothing is accepted.
        let url = Secret::from("https://git.example.com/acme/shop.git");
        let git = open::<dyn GitHost>("plain", Settings::from([("url".into(), url)])).unwrap();
        let mut headers = HeaderMap::new();
        let empty = sign(&Secret::from(""), body.as_bytes());
        headers.insert("x-hub-signature-256", empty.parse().unwrap());
        assert!(git.read_hook(&headers, body.as_bytes()).await.is_err());
    }

    #[tokio::test]
    async fn plain_explains_a_refusal() {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let git = plain(&format!("{}/acme/shop.git", server.uri()));
        let error = git.repos().await.unwrap_err();
        assert!(error.public_message().contains("Git server"), "{error}");
        assert!(!format!("{error:?}").contains("hunter2"));
    }
}
