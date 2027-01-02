//! The button "View deployment" in a pull request.
//!
//! GitHub keeps the list, so Podnest saves nothing. Each preview finds its own ones by their `task`,
//! because all previews of an app share one place, which GitHub calls an environment.

use podnest_core::{Result, Secret};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    LivePreview, ShownPreview,
    github::{GitHub, split},
};

#[derive(Deserialize)]
struct Deployment {
    id: u64,
    sha: String,
}

#[derive(Deserialize)]
struct Status {
    state: String,
}

/// More than one is only open if GitHub did not answer before.
const LOOK_AT: usize = 30;

struct Place<'a> {
    github: &'a GitHub,
    token: Secret,
    path: [&'a str; 4],
}

impl GitHub {
    pub(super) async fn show(&self, preview: &ShownPreview) -> Result<()> {
        let (owner, name) = split(&preview.repo)?;
        let token = self.token_for(owner, name, json!({ "deployments": "write" })).await?;
        let place = Place { github: self, token, path: ["repos", owner, name, "deployments"] };
        let task = format!("deploy:{}", preview.id);
        let mut before = place.newest(&task).await?;
        if let Some(live) = &preview.live {
            let first = match before.first() {
                Some(first) if first.sha == live.commit => place.state(first.id).await?,
                _ => Some("another commit".to_owned()),
            };
            let id = match first.as_deref() {
                Some("success") => return Ok(()),
                // The last try ended between the two requests.
                None => before.remove(0).id,
                _ => place.create(preview, live, &task).await?,
            };
            let mut body = json!({
                "state": "success", "environment_url": live.url, "description": "Ready",
                // Other pull requests are in the same place.
                "auto_inactive": false,
            });
            if let Some(log) = &live.log {
                body["log_url"] = json!(log);
            }
            place.say(id, &body).await?;
        }
        // All before one that has ended have ended too.
        for old in before {
            if place.state(old.id).await?.as_deref() == Some("inactive") {
                break;
            }
            place.say(old.id, &json!({ "state": "inactive" })).await?;
        }
        Ok(())
    }
}

impl Place<'_> {
    fn statuses<'a>(&'a self, id: &'a str) -> [&'a str; 6] {
        let [repos, owner, name, deployments] = self.path;
        [repos, owner, name, deployments, id, "statuses"]
    }

    async fn newest(&self, task: &str) -> Result<Vec<Deployment>> {
        let request = self.github.request(Method::GET, &self.path, &self.token)?;
        let request = request.query(&[("task", task), ("per_page", &LOOK_AT.to_string())]);
        let mut found: Vec<Deployment> = self.github.http.json(request).await?;
        // A server of one's own can send more than that.
        found.truncate(LOOK_AT);
        Ok(found)
    }

    async fn create(&self, preview: &ShownPreview, live: &LivePreview, task: &str) -> Result<u64> {
        let body = json!({
            "ref": live.commit, "task": task, "environment": preview.place,
            // It runs already, so GitHub must neither merge anything nor wait for tests.
            "auto_merge": false, "required_contexts": [],
            "transient_environment": true, "production_environment": false,
        });
        let request = self.github.request(Method::POST, &self.path, &self.token)?;
        Ok(self.github.http.json::<Deployment>(request.json(&body)).await?.id)
    }

    /// `None` if nobody said anything about it yet.
    async fn state(&self, id: u64) -> Result<Option<String>> {
        let id = id.to_string();
        let request = self.github.request(Method::GET, &self.statuses(&id), &self.token)?;
        let found: Vec<Status> = self.github.http.json(request.query(&[("per_page", "1")])).await?;
        Ok(found.into_iter().next().map(|status| status.state))
    }

    async fn say(&self, id: u64, body: &Value) -> Result<()> {
        let id = id.to_string();
        let request = self.github.request(Method::POST, &self.statuses(&id), &self.token)?;
        self.github.http.send(request.json(body)).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    use super::*;
    use crate::git::{
        GitHost,
        github::tests::{MAIN, github, stand_in},
    };

    const PLACE: &str = "/api/v3/repos/acme/shop/deployments";

    fn preview(live: bool) -> ShownPreview {
        ShownPreview {
            repo: "acme/shop".into(),
            id: "pre_7".into(),
            place: "Preview of shop/web".into(),
            live: live.then(|| LivePreview {
                commit: MAIN.into(),
                url: "https://web-pr-7.apps.test".into(),
                log: Some("https://podnest.test/deploys/1".into()),
            }),
        }
    }

    /// GitHub with these deployments, the newest first.
    async fn with(list: &[(u64, &str, Option<&str>)]) -> (MockServer, Box<dyn GitHost>) {
        let wanted = json!({ "repositories": ["shop"], "permissions": { "deployments": "write" } });
        let server = stand_in(wanted).await;
        let all: Vec<Value> =
            list.iter().map(|(id, sha, _)| json!({ "id": id, "sha": sha })).collect();
        Mock::given(method("GET"))
            .and(path(PLACE))
            .and(query_param("task", "deploy:pre_7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(all))
            .mount(&server)
            .await;
        for (id, _, state) in list {
            let states: Vec<Value> = state.iter().map(|state| json!({ "state": state })).collect();
            Mock::given(method("GET"))
                .and(path(format!("{PLACE}/{id}/statuses")))
                .respond_with(ResponseTemplate::new(200).set_body_json(states))
                .mount(&server)
                .await;
        }
        let git = github(Some(&server.uri()));
        (server, git)
    }

    async fn expect(server: &MockServer, at: &str, body: Value) {
        Mock::given(method("POST"))
            .and(path(format!("{PLACE}{at}")))
            .and(header("authorization", "Bearer ghs_x.y"))
            .and(body_json(body))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": 9, "sha": MAIN })))
            .expect(1)
            .mount(server)
            .await;
    }

    fn ready() -> Value {
        json!({
            "state": "success", "environment_url": "https://web-pr-7.apps.test",
            "description": "Ready", "auto_inactive": false,
            "log_url": "https://podnest.test/deploys/1",
        })
    }

    #[tokio::test]
    async fn a_new_commit_takes_the_place_of_the_one_before() {
        let (server, git) = with(&[
            (8, "older", Some("success")),
            (7, "old", Some("inactive")),
            (6, "oldest", None),
        ])
        .await;
        let new = json!({
            "ref": MAIN, "task": "deploy:pre_7", "environment": "Preview of shop/web",
            "auto_merge": false, "required_contexts": [], "transient_environment": true,
            "production_environment": false,
        });
        expect(&server, "", new).await;
        expect(&server, "/9/statuses", ready()).await;
        expect(&server, "/8/statuses", json!({ "state": "inactive" })).await;
        git.show_preview(&preview(true)).await.unwrap();
    }

    #[tokio::test]
    async fn the_same_commit_is_shown_once() {
        // Any other request gets a 404, and so an error.
        let (_server, git) = with(&[(8, MAIN, Some("success"))]).await;
        git.show_preview(&preview(true)).await.unwrap();
        // The last try ended before GitHub heard the address.
        let (server, git) = with(&[(8, MAIN, None)]).await;
        expect(&server, "/8/statuses", ready()).await;
        git.show_preview(&preview(true)).await.unwrap();
    }

    #[tokio::test]
    async fn a_list_that_is_too_long_is_cut() {
        let list: Vec<_> = (1..=40).map(|id| (id, "old", Some("success"))).collect();
        let (server, git) = with(&list).await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
            .expect(LOOK_AT as u64)
            .mount(&server)
            .await;
        git.show_preview(&preview(false)).await.unwrap();
    }

    #[tokio::test]
    async fn a_closed_preview_is_no_longer_shown() {
        let (server, git) = with(&[(8, MAIN, Some("success")), (7, "old", Some("inactive"))]).await;
        expect(&server, "/8/statuses", json!({ "state": "inactive" })).await;
        git.show_preview(&preview(false)).await.unwrap();
        // There was never one.
        let (_server, git) = with(&[]).await;
        git.show_preview(&preview(false)).await.unwrap();
    }
}
