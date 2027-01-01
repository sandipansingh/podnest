//! An AI app in the cloud, such as ChatGPT or claude.ai, signs in and uses the address `/mcp`.
mod common;

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use common::{Web, config};
use podnest_actions::testing::Team;
use podnest_api::{EngineClient, app};
use podnest_db::{
    Db,
    entities::{api_keys, projects},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
    testing::both,
};
use reqwest::{Method, StatusCode, Url, header::WWW_AUTHENTICATE};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const BACK: &str = "https://ai.example/callback";
const VERIFIER: &str = "a-long-enough-verifier-that-only-the-ai-app-knows";
const HOME: &str = "https://deploy.example.com";

struct Cloud {
    web: Web,
    team: Team,
    /// Where `web` listens in this test. Everybody else knows it as `HOME`.
    url: String,
    http: reqwest::Client,
    owner: String,
}

impl Cloud {
    async fn new(db: Db) -> Self {
        let (web, team) = Web::with_team(db).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut config = config(web.folder.path());
        config.web_addr = address;
        let router = app(web.cx.clone(), EngineClient::new(&config.engine_socket), &config).0;
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let owner = web.session(&team.owner).await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        Self { web, team, url: format!("http://{address}"), http, owner }
    }

    async fn switched_on(db: Db) -> Self {
        let cloud = Self::new(db).await;
        cloud.switch(true).await;
        cloud
    }

    async fn switch(&self, on: bool) {
        let body = json!({ "values": { "mcp.by_address": on } });
        self.web.call(&self.owner, "PATCH /settings", body).await.is(200);
    }

    /// The keys that AI apps got.
    async fn keys(&self) -> Vec<api_keys::Model> {
        let named = api_keys::Entity::find().filter(api_keys::Column::Name.eq("Cloud AI"));
        named.all(self.web.cx.db.read()).await.unwrap()
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let answer = self.http.get(format!("{}{path}", self.url)).send().await.unwrap();
        (answer.status(), answer.json().await.unwrap_or_default())
    }

    async fn register(&self, client: Value) -> (StatusCode, Value) {
        let request = self.http.post(format!("{}/mcp/register", self.url)).json(&client);
        let answer = request.send().await.unwrap();
        (answer.status(), answer.json().await.unwrap())
    }

    async fn client_id(&self) -> String {
        let client = json!({ "client_name": "Cloud AI", "redirect_uris": [BACK],
            "token_endpoint_auth_method": "client_secret_post" });
        let (status, made) = self.register(client).await;
        assert_eq!(status, 201, "{made}");
        assert_eq!(made["token_endpoint_auth_method"], "none", "there are no secrets: {made}");
        made["client_id"].as_str().unwrap().to_owned()
    }

    fn yes(&self, client_id: &str) -> Value {
        json!({
            "client_id": client_id, "redirect_uri": BACK, "state": "s & t",
            "code_challenge": BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER)),
            "code_challenge_method": "S256", "resource": format!("{HOME}/mcp"),
            "team_id": self.team.id, "permissions": ["*"],
        })
    }

    /// The person says yes, and the browser brings the code back to the AI app.
    async fn code(&self, client_id: &str) -> String {
        let yes = self.yes(client_id);
        let said = self.web_call("POST", "/mcp/sign-in", yes).await;
        let back = Url::parse(said["redirect_to"].as_str().unwrap()).unwrap();
        assert!(back.as_str().starts_with(BACK), "{back}");
        let value = |name: &str| {
            back.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
        };
        assert_eq!(value("state").unwrap(), "s & t");
        assert_eq!(value("iss").unwrap(), HOME);
        value("code").unwrap()
    }

    /// Through the running `web`, because codes are only in its memory.
    async fn web_call(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.as_owner(method, path, body).await;
        assert_eq!(status, 200, "{answer}");
        answer
    }

    async fn as_owner(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let method = Method::from_bytes(method.as_bytes()).unwrap();
        let request = self.http.request(method, format!("{}/api/v1{path}", self.url));
        let answer = request.header("cookie", &self.owner).json(&body).send().await.unwrap();
        (answer.status(), answer.json().await.unwrap())
    }

    async fn token(&self, change: &[(&str, &str)], client_id: &str, code: &str) -> (u16, Value) {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", client_id),
            ("redirect_uri", BACK),
            ("code_verifier", VERIFIER),
        ];
        for (name, value) in change {
            form.iter_mut().find(|(known, _)| known == name).unwrap().1 = value;
        }
        let request = self.http.post(format!("{}/mcp/token", self.url)).form(&form);
        let answer = request.send().await.unwrap();
        assert_eq!(answer.headers()["cache-control"], "no-store");
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    async fn signed_in(&self) -> String {
        let client_id = self.client_id().await;
        let code = self.code(&client_id).await;
        let (status, token) = self.token(&[], &client_id, &code).await;
        assert_eq!(status, 200, "{token}");
        assert_eq!(token["token_type"], "Bearer");
        token["access_token"].as_str().unwrap().to_owned()
    }

    async fn ask(&self, token: &str, method: &str, params: Value) -> reqwest::Response {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let request = self.http.post(format!("{}/mcp", self.url)).json(&body);
        let request = request
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18")
            // As Caddy does.
            .header("host", "deploy.example.com")
            .header("x-forwarded-for", "203.0.113.7");
        let request = if token.is_empty() { request } else { request.bearer_auth(token) };
        request.send().await.unwrap()
    }

    async fn tool(&self, token: &str, name: &str, arguments: Value) -> String {
        let params = json!({ "name": name, "arguments": arguments });
        let answer = self.ask(token, "tools/call", params).await;
        assert_eq!(answer.status(), 200);
        let answer: Value = answer.json().await.unwrap();
        answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}")).into()
    }
}

#[tokio::test]
async fn it_is_off_at_first_and_nothing_is_there() {
    both(async |db| {
        let cloud = Cloud::new(db).await;
        for path in [
            "/.well-known/oauth-protected-resource",
            "/.well-known/oauth-protected-resource/mcp",
            "/.well-known/oauth-authorization-server",
            "/mcp",
        ] {
            assert_eq!(cloud.get(path).await.0, 404, "{path}");
        }
        assert_eq!(cloud.ask("", "tools/list", json!({})).await.status(), 404);
        assert_eq!(cloud.register(json!({ "redirect_uris": [BACK] })).await.0, 404);
        assert_eq!(cloud.as_owner("POST", "/mcp/sign-in", cloud.yes("x")).await.0, 404);

        // A key that it gave out does not work there any more once it is off again.
        cloud.switch(true).await;
        let token = cloud.signed_in().await;
        assert_eq!(cloud.ask(&token, "tools/list", json!({})).await.status(), 200);
        cloud.switch(false).await;
        assert_eq!(cloud.ask(&token, "tools/list", json!({})).await.status(), 404);
    })
    .await;
}

#[tokio::test]
async fn an_ai_app_finds_its_way_from_the_address_alone() {
    both(async |db| {
        let cloud = Cloud::switched_on(db).await;
        let refused = cloud.ask("", "initialize", json!({})).await;
        assert_eq!(refused.status(), 401);
        let where_to = refused.headers()[WWW_AUTHENTICATE].to_str().unwrap().to_owned();
        let page = format!("{HOME}/.well-known/oauth-protected-resource/mcp");
        assert_eq!(where_to, format!("Bearer resource_metadata=\"{page}\""));
        let (_, resource) = cloud.get("/.well-known/oauth-protected-resource/mcp").await;
        assert_eq!(resource["resource"], format!("{HOME}/mcp"));
        assert_eq!(resource["authorization_servers"], json!([HOME]));
        let (_, server) = cloud.get("/.well-known/oauth-authorization-server").await;
        assert_eq!(server["issuer"], HOME);
        assert_eq!(server["authorization_endpoint"], format!("{HOME}/mcp/authorize"));
        assert_eq!(server["code_challenge_methods_supported"], json!(["S256"]));
        assert_eq!(server["authorization_response_iss_parameter_supported"], true);

        // The dashboard gets the question as one word, because its router changes odd values.
        let question = "client_id=x&state=12345678901234567890";
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        let page = http.build().unwrap().get(format!("{}/mcp/authorize?{question}", cloud.url));
        let page = page.send().await.unwrap();
        assert_eq!(page.status(), 303);
        let ask = BASE64_URL_SAFE_NO_PAD.encode(question);
        assert_eq!(page.headers()["location"], format!("/connect-ai?ask={ask}"));

        let wrong = cloud.ask("pod_wrong", "initialize", json!({})).await;
        assert_eq!(wrong.status(), 401);
        assert!(wrong.headers()[WWW_AUTHENTICATE].to_str().unwrap().contains("invalid_token"));
    })
    .await;
}

#[tokio::test]
async fn it_signs_in_uses_tools_and_its_risky_change_waits() {
    both(async |db| {
        let cloud = Cloud::switched_on(db).await;
        let token = cloud.signed_in().await;
        let keys = cloud.keys().await;
        let [key] = &keys[..] else { panic!("one key, not {}", keys.len()) };
        assert!(key.for_ai);
        assert_eq!((&*key.name, key.user_id.as_ref()), ("Cloud AI", Some(&cloud.team.owner.id)));

        let hello = json!({ "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": { "name": "cloud", "version": "1" } });
        let hello: Value = cloud.ask(&token, "initialize", hello).await.json().await.unwrap();
        assert_eq!(hello["result"]["serverInfo"]["name"], "podnest", "{hello}");
        let tools: Value = cloud.ask(&token, "tools/list", json!({})).await.json().await.unwrap();
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 5, "{tools}");

        let new = json!({ "operation": "POST /projects",
            "body": { "team_id": cloud.team.id, "name": "Shop" } });
        let made = cloud.tool(&token, "make_change", new).await;
        assert!(made.starts_with("Done."), "{made}");
        let project = projects::Entity::find().one(cloud.web.cx.db.read()).await.unwrap().unwrap();
        let history = cloud.web_call("GET", "/audit-events", Value::Null).await.to_string();
        assert!(history.contains("203.0.113.7"), "the address of the AI app: {history}");

        let delete = json!({ "operation": "DELETE /projects/{id}", "path": { "id": project.id } });
        let waits = cloud.tool(&token, "make_change", delete).await;
        assert!(waits.contains("has to approve"), "{waits}");
        let project = projects::Entity::find().one(cloud.web.cx.db.read()).await.unwrap().unwrap();
        assert!(project.deleted_at.is_none());

        // Deleting the key in the dashboard ends the connection.
        cloud.web_call("DELETE", &format!("/api-keys/{}", key.id), Value::Null).await;
        assert_eq!(cloud.ask(&token, "tools/list", json!({})).await.status(), 401);
    })
    .await;
}

#[tokio::test]
async fn a_code_works_once_and_only_for_who_asked() {
    both(async |db| {
        let cloud = Cloud::switched_on(db).await;
        let client_id = cloud.client_id().await;
        let other = cloud.register(json!({ "client_name": "B", "redirect_uris": [BACK] })).await.1;
        let other = other["client_id"].as_str().unwrap();
        for wrong in [
            ("code_verifier", "another-verifier-that-is-also-long-enough-for-this"),
            ("redirect_uri", "https://ai.example/other"),
            ("client_id", other),
            ("code", "made-up"),
        ] {
            let code = cloud.code(&client_id).await;
            let (status, answer) = cloud.token(&[wrong], &client_id, &code).await;
            assert_eq!((status, &answer["error"]), (400, &json!("invalid_grant")), "{wrong:?}");
            if wrong.0 != "code" {
                // Nobody can try again with the same code.
                assert_eq!(cloud.token(&[], &client_id, &code).await.0, 400, "{wrong:?}");
            }
        }
        let code = cloud.code(&client_id).await;
        let (_, answer) = cloud.token(&[("grant_type", "password")], &client_id, &code).await;
        assert_eq!(answer["error"], "unsupported_grant_type");
        assert_eq!(cloud.token(&[], &client_id, &code).await.0, 200);
        assert_eq!(cloud.token(&[], &client_id, &code).await.0, 400);
    })
    .await;
}

#[tokio::test]
async fn nobody_is_sent_to_an_address_that_was_not_registered() {
    both(async |db| {
        let cloud = Cloud::switched_on(db).await;
        for bad in [
            "http://ai.example/callback",
            "javascript:alert(1)",
            "https://ai.example/callback#part",
            "https://me:pw@ai.example/callback",
            "/callback",
        ] {
            let (status, answer) = cloud.register(json!({ "redirect_uris": [bad] })).await;
            assert_eq!((status.as_u16(), &answer["error"]), (400, &json!("invalid_redirect_uri")));
        }
        assert_eq!(cloud.register(json!({ "redirect_uris": [] })).await.0, 400);

        let client_id = cloud.client_id().await;
        let ask = |name: &str, value: &str| {
            let mut yes = cloud.yes(&client_id);
            yes[name] = json!(value);
            yes
        };
        for wrong in [
            ask("redirect_uri", "https://evil.example/callback"),
            ask("redirect_uri", "https://ai.example/callback/more"),
            ask("client_id", "made-up"),
            ask("code_challenge", "short"),
            ask("code_challenge_method", "plain"),
            ask("resource", "https://other.example/mcp"),
        ] {
            let (status, answer) = cloud.as_owner("POST", "/mcp/sign-in", wrong.clone()).await;
            assert_eq!(status, 400, "{wrong} {answer}");
        }
        assert!(cloud.keys().await.is_empty());

        // A program on a person's own computer takes another port each time.
        let local = json!({ "client_name": "Local", "redirect_uris": ["http://localhost/back"] });
        let local = cloud.register(local).await.1["client_id"].as_str().unwrap().to_owned();
        let mut yes = cloud.yes(&local);
        yes["redirect_uri"] = json!("http://localhost:4567/back");
        cloud.web_call("POST", "/mcp/sign-in", yes.clone()).await;
        yes["redirect_uri"] = json!("http://localhost:4567/other");
        assert_eq!(cloud.as_owner("POST", "/mcp/sign-in", yes).await.0, 400);
    })
    .await;
}

#[tokio::test]
async fn the_person_sees_who_asks_and_only_a_person_can_say_yes() {
    both(async |db| {
        let cloud = Cloud::switched_on(db).await;
        let client_id = cloud.client_id().await;
        let yes = cloud.yes(&client_id);
        let mut page = Url::parse("http://x/mcp/sign-in").unwrap();
        for name in ["client_id", "redirect_uri", "state", "code_challenge", "resource"] {
            page.query_pairs_mut().append_pair(name, yes[name].as_str().unwrap());
        }
        page.query_pairs_mut().append_pair("code_challenge_method", "S256");
        let path = format!("{}?{}", page.path(), page.query().unwrap());
        let asks = cloud.web_call("GET", &path, Value::Null).await;
        assert_eq!((&asks["name"], &asks["sends_to"]), (&json!("Cloud AI"), &json!("ai.example")));
        assert_eq!(asks["on_this_computer"], false);
        let no = asks["refuse_url"].as_str().unwrap();
        assert!(no.starts_with(BACK) && no.contains("error=access_denied"), "{no}");

        // An AI that is already in cannot let another one in.
        let token = cloud.signed_in().await;
        let request = cloud.http.post(format!("{}/api/v1/mcp/sign-in", cloud.url));
        let answer = request.bearer_auth(&token).json(&yes).send().await.unwrap();
        assert_eq!(answer.status(), 409);

        // A key that is not for an AI would skip the approvals.
        let new = json!({ "team_id": cloud.team.id, "name": "Script", "permissions": ["*"] });
        let script = cloud.web_call("POST", "/api-keys", new).await;
        let script = script["token"].as_str().unwrap();
        assert_eq!(cloud.ask(script, "tools/list", json!({})).await.status(), 403);
        // The cookie of a browser is no key.
        let request = cloud.http.post(format!("{}/mcp", cloud.url)).header("cookie", &cloud.owner);
        assert_eq!(request.json(&json!({})).send().await.unwrap().status(), 401);
    })
    .await;
}
