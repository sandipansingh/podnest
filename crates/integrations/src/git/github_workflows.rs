//! Builds on GitHub's machines: starting a workflow, and knowing it when it calls back.
//! <https://docs.github.com/en/rest/actions/workflows#create-a-workflow-dispatch-event>,
//! <https://docs.github.com/en/actions/reference/security/oidc>
//!
//! GitHub signs a token for each running workflow. It says which repository, branch and file it is,
//! and for whom the workflow asked for it. So no secret has to be stored at GitHub.

use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use podnest_core::{Error, Result, Secret};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use url::Url;

use super::{
    StartWorkflow, Workflow, WorkflowEnd,
    github::{GitHub, OWN_CLOUD, on_cloud, split},
};
use crate::http::{LIMITED, join};

/// How far the clocks of two servers may differ, in seconds.
const DRIFT: u64 = 60;
const LONGEST_TOKEN: usize = 16 * 1024;

#[derive(Deserialize)]
struct Head {
    alg: String,
    kid: String,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: String,
    exp: u64,
    nbf: Option<u64>,
    run_id: String,
    #[serde(default)]
    runner_environment: String,
    #[serde(flatten)]
    workflow: Workflow,
}

impl Claims {
    fn fit(&self, issuer: &Url, public: bool, audience: &str, now: u64) -> bool {
        self.iss.trim_end_matches('/') == issuer.as_str().trim_end_matches('/')
            && self.aud == audience
            && self.exp.saturating_add(DRIFT) > now
            && self.nbf.is_none_or(|from| from <= now + DRIFT)
            // Whoever may start a workflow by hand can choose its machine, also one of their own. An
            // Enterprise Server has no other machines than those of its owner.
            && (!public || self.runner_environment == "github-hosted")
    }
}

#[derive(Deserialize)]
struct Run {
    status: String,
    conclusion: Option<String>,
}

#[derive(Deserialize)]
struct Jobs {
    jobs: Vec<Job>,
}

#[derive(Deserialize)]
struct Job {
    #[serde(default)]
    steps: Vec<Value>,
}

#[derive(Deserialize)]
struct Keys {
    keys: Vec<Value>,
}

#[derive(Deserialize)]
struct Key {
    kid: String,
    n: String,
    e: String,
}

fn wrong() -> Error {
    Error::invalid("token", "This is not a valid token of a GitHub workflow for this address.")
}

fn decode(text: &str) -> Result<Vec<u8>> {
    BASE64_URL_SAFE_NO_PAD.decode(text).map_err(|_| wrong())
}

fn read<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_slice(&decode(text)?).map_err(|_| wrong())
}

/// Who signs the tokens, and whether anyone can have machines of their own there.
fn issuer(web: &Url) -> Result<(Url, bool)> {
    Ok(match web.host_str() {
        Some("github.com") => {
            let fixed = "https://token.actions.githubusercontent.com";
            (fixed.parse().expect("a valid address"), true)
        }
        Some(host) if host.ends_with(OWN_CLOUD) => (on_cloud("token.actions", host)?, true),
        _ => (join(web, ["_services", "token"])?, false),
    })
}

impl GitHub {
    pub(super) async fn start(&self, start: &StartWorkflow) -> Result<String> {
        let (owner, name) = split(&start.repo)?;
        let token = self.token_for(owner, name, json!({ "actions": "write" }));
        let token = token.await.map_err(|error| match error {
            // The hourly limit has nothing to do with it.
            Error::Conflict { message } if !message.contains(LIMITED) => Error::conflict(format!(
                "{message} Podnest's app needs the permission \"Actions: read and write\" to start \
                 builds. Check it at GitHub, in the app's settings."
            )),
            error => error,
        })?;
        let path = ["repos", owner, name, "actions", "workflows", &start.file, "dispatches"];
        let mut body =
            json!({ "ref": start.branch, "inputs": start.inputs, "return_run_details": true });
        let ask = async |body: &Value| {
            let request = self.request(Method::POST, &path, &token)?.json(body);
            self.http.ask(request.build().map_err(|error| self.http.failed(error))?).await
        };
        let mut answer = ask(&body).await?;
        // An older Enterprise Server may refuse a field that it does not know. Nothing was started.
        if answer.status() == StatusCode::UNPROCESSABLE_ENTITY {
            body.as_object_mut().expect("an object").remove("return_run_details");
            answer = ask(&body).await?;
        }
        let status = answer.status();
        let file = format!(".github/workflows/{}", start.file);
        match status {
            StatusCode::NOT_FOUND => {
                return Err(Error::conflict(format!(
                    "The file {file} is missing in {}. Podnest shows its content in the app's \
                     settings. Add it to the main branch of the repository.",
                    start.repo
                )));
            }
            StatusCode::UNPROCESSABLE_ENTITY => {
                return Err(Error::conflict(format!(
                    "GitHub could not start {file} for the branch \"{}\". The file must be on that \
                     branch, and exactly as Podnest shows it.",
                    start.branch
                )));
            }
            status if !status.is_success() => return Err(self.http.answered(status, "")),
            _ => {}
        }
        // GitHub names the run, but an older Enterprise Server does not. Then the list of all runs is
        // right.
        let run = self.http.body(answer).await.ok();
        let run = run.and_then(|run| serde_json::from_slice::<Value>(&run).ok());
        let run = run.and_then(|run| Some(run["workflow_run_id"].as_u64()?.to_string()));
        let path = ["actions", "workflows", &start.file];
        let url = match &run {
            Some(run) => join(&self.place.web, [owner, name, "actions", "runs", run])?,
            None => join(&self.place.web, [owner, name].into_iter().chain(path))?,
        };
        Ok(url.into())
    }

    pub(super) async fn ended(&self, repo: &str, url: &str) -> Result<Option<WorkflowEnd>> {
        // Without a number it is the list of all runs, which says nothing about this one.
        let Some(run) = url.rsplit_once("/runs/").and_then(|(_, run)| run.parse::<u64>().ok())
        else {
            return Ok(None);
        };
        let (owner, name) = split(repo)?;
        let token = self.token_for(owner, name, json!({ "actions": "read" })).await?;
        let run = run.to_string();
        let path = ["repos", owner, name, "actions", "runs", &run, "jobs"];
        let answer: Run = self.http.json(self.request(Method::GET, &path[..6], &token)?).await?;
        if answer.status != "completed" {
            return Ok(None);
        }
        if answer.conclusion.as_deref() == Some("cancelled") {
            return Ok(Some(WorkflowEnd::Canceled));
        }
        let jobs: Jobs = self.http.json(self.request(Method::GET, &path, &token)?).await?;
        let ran = jobs.jobs.iter().any(|job| !job.steps.is_empty());
        Ok(Some(if ran { WorkflowEnd::Ran } else { WorkflowEnd::NotStarted }))
    }

    pub(super) async fn check(&self, token: &Secret, audience: &str) -> Result<Workflow> {
        let token = token.expose();
        let (signed, signature) = token.rsplit_once('.').ok_or_else(wrong)?;
        let (head, body) = signed.split_once('.').ok_or_else(wrong)?;
        if token.len() > LONGEST_TOKEN {
            return Err(wrong());
        }
        let head: Head = read(head)?;
        let claims: Claims = read(body)?;
        let (issuer, public) = issuer(&self.place.web)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        // Before GitHub is asked for its keys, so that a made-up token costs nothing.
        if head.alg != "RS256" || !claims.fit(&issuer, public, audience, now) {
            return Err(wrong());
        }
        let keys = self.http.get(join(&issuer, [".well-known", "jwks"])?);
        let keys: Keys = self.http.json(keys).await?;
        // Keys of other kinds are none of ours.
        let mut keys =
            keys.keys.into_iter().filter_map(|key| serde_json::from_value::<Key>(key).ok());
        let key = keys.find(|key| key.kid == head.kid).ok_or_else(wrong)?;
        let key = RsaPublicKeyComponents { n: decode(&key.n)?, e: decode(&key.e)? };
        key.verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &decode(signature)?)
            .map_err(|_| wrong())?;

        let mut workflow = claims.workflow;
        let (owner, name) = split(&workflow.repository)?;
        workflow.url =
            join(&self.place.web, [owner, name, "actions", "runs", &claims.run_id])?.into();
        Ok(workflow)
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::LazyLock};

    use aws_lc_rs::{
        encoding::{AsDer, Pkcs8V1Der},
        rand::SystemRandom,
        rsa::KeySize,
        signature::{KeyPair, RSA_PKCS1_SHA256, RsaKeyPair},
    };
    use base64::prelude::BASE64_STANDARD;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::{Settings, git::GitHost, open};

    const FOR: &str = "https://podnest.test/api/v1/hooks/build/dep_1";

    static KEY: LazyLock<RsaKeyPair> =
        LazyLock::new(|| RsaKeyPair::generate(KeySize::Rsa2048).unwrap());

    fn encode(bytes: impl AsRef<[u8]>) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(bytes)
    }

    fn now() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
    }

    fn github(server: &MockServer) -> Box<dyn GitHost> {
        let der = AsDer::<Pkcs8V1Der>::as_der(&*KEY).unwrap();
        let text = BASE64_STANDARD.encode(der.as_ref());
        let key = format!("-----BEGIN PRIVATE KEY-----\n{text}\n-----END PRIVATE KEY-----\n");
        let settings = Settings::from([
            ("app_id".into(), Secret::from("4711")),
            ("private_key".into(), Secret::from(key)),
            ("url".into(), Secret::from(server.uri())),
        ]);
        open("github", settings).unwrap()
    }

    fn claims(server: &MockServer) -> Value {
        json!({
            "iss": format!("{}/_services/token", server.uri()), "aud": FOR,
            "exp": now() + 300, "nbf": now() - 10, "run_id": "99",
            "repository": "acme/shop", "ref": "refs/heads/main",
            "workflow_ref": "acme/shop/.github/workflows/podnest.yml@refs/heads/main",
            "event_name": "workflow_dispatch",
        })
    }

    fn token(alg: &str, claims: &Value, key: &RsaKeyPair) -> String {
        let head = encode(json!({ "alg": alg, "kid": "k1" }).to_string());
        let signed = format!("{head}.{}", encode(claims.to_string()));
        let mut signature = vec![0; key.public_modulus_len()];
        let random = SystemRandom::new();
        key.sign(&RSA_PKCS1_SHA256, &random, signed.as_bytes(), &mut signature).unwrap();
        format!("{signed}.{}", encode(signature))
    }

    async fn stand_in() -> MockServer {
        let server = MockServer::start().await;
        // The parts of a key with 2048 bits are always at the same place.
        let public = KEY.public_key().as_ref();
        let keys = json!({ "keys": [
            { "kid": "other", "kty": "EC" },
            {
                "kid": "k1", "kty": "RSA",
                "n": encode(&public[9..265]),
                "e": encode([1, 0, 1]),
            },
        ]});
        Mock::given(path("/_services/token/.well-known/jwks"))
            .respond_with(ResponseTemplate::new(200).set_body_json(keys))
            .mount(&server)
            .await;
        Mock::given(path("/api/v3/repos/acme/shop/installation"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 7 })))
            .mount(&server)
            .await;
        Mock::given(path("/api/v3/app/installations/7/access_tokens"))
            .and(body_partial_json(json!({ "repositories": ["shop"] })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "token": "ghs_x" })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn a_running_workflow_is_known_by_its_token() {
        let server = stand_in().await;
        let token = Secret::from(token("RS256", &claims(&server), &KEY));
        let workflow = github(&server).check_workflow(&token, FOR).await.unwrap();
        assert_eq!(
            workflow,
            Workflow {
                repository: "acme/shop".into(),
                r#ref: "refs/heads/main".into(),
                workflow_ref: "acme/shop/.github/workflows/podnest.yml@refs/heads/main".into(),
                event_name: "workflow_dispatch".into(),
                url: format!("{}/acme/shop/actions/runs/99", server.uri()),
            }
        );
    }

    #[test]
    fn each_kind_of_github_signs_at_its_own_address() {
        for (web, signs, public) in [
            ("https://github.com", "https://token.actions.githubusercontent.com/", true),
            ("https://acme.ghe.com", "https://token.actions.acme.ghe.com/", true),
            ("https://github.example.com", "https://github.example.com/_services/token", false),
        ] {
            let found = issuer(&web.parse().unwrap()).unwrap();
            assert_eq!((found.0.as_str(), found.1), (signs, public));
        }
    }

    #[test]
    fn a_machine_of_their_own_cannot_build_where_anyone_can_have_one() {
        for (web, own_machine_fits) in [
            ("https://github.com", false),
            ("https://acme.ghe.com", false),
            ("https://github.example.com", true),
        ] {
            let (issuer, public) = issuer(&web.parse().unwrap()).unwrap();
            for (machine, fits) in
                [("github-hosted", true), ("self-hosted", own_machine_fits), ("", own_machine_fits)]
            {
                let claims: Claims = serde_json::from_value(json!({
                    "iss": issuer, "aud": FOR, "exp": 1000, "run_id": "99",
                    "runner_environment": machine, "repository": "acme/shop",
                    "ref": "refs/heads/main", "workflow_ref": "x", "event_name": "x",
                }))
                .unwrap();
                assert_eq!(claims.fit(&issuer, public, FOR, 900), fits, "{web} {machine}");
            }
        }
    }

    #[tokio::test]
    async fn the_hourly_limit_is_not_taken_for_a_missing_permission() {
        let server = MockServer::start().await;
        let limit = ResponseTemplate::new(403).insert_header("x-ratelimit-remaining", "0");
        Mock::given(any()).respond_with(limit).mount(&server).await;
        let message = github(&server).start_workflow(&build()).await.unwrap_err().public_message();
        assert!(message.contains("fewer requests") && !message.contains("permission"), "{message}");
    }

    #[tokio::test]
    async fn every_other_token_is_refused() {
        let server = stand_in().await;
        let git = github(&server);
        let good = claims(&server);
        let but = |name: &str, value: Value| {
            let mut claims = good.clone();
            claims[name] = value;
            token("RS256", &claims, &KEY)
        };
        let stranger = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let real = token("RS256", &good, &KEY);
        let (start, signature) = real.rsplit_once('.').unwrap();
        let head = start.split_once('.').unwrap().0;
        let mut other = good.clone();
        other["repository"] = json!("eve/shop");
        let bad = [
            ("for another deploy", but("aud", json!(format!("{FOR}2")))),
            ("of another issuer", but("iss", json!("https://eve.test"))),
            ("too old", but("exp", json!(now() - 120))),
            ("too early", but("nbf", json!(now() + 120))),
            ("without a time", but("exp", Value::Null)),
            ("signed by a stranger", token("RS256", &good, &stranger)),
            ("changed", format!("{head}.{}.{signature}", encode(other.to_string()))),
            ("not signed", format!("{start}.")),
            ("without a method", token("none", &good, &KEY)),
            ("with a shared key", token("HS256", &good, &KEY)),
            ("empty", String::new()),
        ];
        for (what, token) in bad {
            let error = git.check_workflow(&Secret::from(token), FOR).await.unwrap_err();
            let refused = matches!(&error, Error::Invalid { field, .. } if field == "token");
            assert!(refused, "{what}: {error}");
        }
    }

    fn build() -> StartWorkflow {
        StartWorkflow {
            repo: "acme/shop".into(),
            branch: "main".into(),
            file: "podnest.yml".into(),
            inputs: BTreeMap::from([("deploy".into(), "dep_1".into())]),
        }
    }

    async fn answers(status: u16, body: Value) -> (MockServer, Result<String>) {
        let server = stand_in().await;
        Mock::given(method("POST"))
            .and(path("/api/v3/repos/acme/shop/actions/workflows/podnest.yml/dispatches"))
            .and(header("authorization", "Bearer ghs_x"))
            .and(body_partial_json(json!({ "ref": "main", "inputs": { "deploy": "dep_1" } })))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        let url = github(&server).start_workflow(&build()).await;
        (server, url)
    }

    #[tokio::test]
    async fn a_workflow_is_started_and_can_be_watched() {
        let (server, url) = answers(200, json!({ "workflow_run_id": 99 })).await;
        assert_eq!(url.unwrap(), format!("{}/acme/shop/actions/runs/99", server.uri()));
    }

    #[tokio::test]
    async fn an_older_github_does_not_name_the_run() {
        let server = stand_in().await;
        let start = "/api/v3/repos/acme/shop/actions/workflows/podnest.yml/dispatches";
        Mock::given(path(start))
            .and(body_json(json!({ "ref": "main", "inputs": { "deploy": "dep_1" } })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path(start)).respond_with(ResponseTemplate::new(422)).mount(&server).await;
        let git = github(&server);
        let url = git.start_workflow(&build()).await.unwrap();
        let all = format!("{}/acme/shop/actions/workflows/podnest.yml", server.uri());
        assert_eq!(url, all);
        assert_eq!(git.ended_workflow("acme/shop", &url).await.unwrap(), None);
    }

    #[tokio::test]
    async fn the_end_of_a_workflow_is_seen() {
        use WorkflowEnd::*;
        for (status, conclusion, steps, end) in [
            ("queued", None, json!([]), None),
            ("in_progress", None, json!([{ "name": "Build" }]), None),
            ("completed", Some("failure"), json!([]), Some(NotStarted)),
            ("completed", Some("cancelled"), json!([]), Some(Canceled)),
            ("completed", Some("failure"), json!([{ "name": "Build" }]), Some(Ran)),
            ("completed", Some("success"), json!([{ "name": "Build" }]), Some(Ran)),
        ] {
            let server = stand_in().await;
            let run = json!({ "status": status, "conclusion": conclusion });
            let jobs = json!({ "jobs": [{ "id": 1, "steps": steps }] });
            for (place, body) in [("99", run), ("99/jobs", jobs)] {
                Mock::given(method("GET"))
                    .and(path(format!("/api/v3/repos/acme/shop/actions/runs/{place}")))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .mount(&server)
                    .await;
            }
            let url = format!("{}/acme/shop/actions/runs/99", server.uri());
            let found = github(&server).ended_workflow("acme/shop", &url).await.unwrap();
            assert_eq!(found, end, "{status} {conclusion:?}");
        }
    }

    #[tokio::test]
    async fn a_missing_file_is_explained() {
        for (status, word) in [(404, "missing"), (422, "exactly as Podnest shows it")] {
            let message = answers(status, json!({})).await.1.unwrap_err().public_message();
            assert!(message.contains(word), "{message}");
            assert!(message.contains(".github/workflows/podnest.yml"), "{message}");
        }
    }
}
