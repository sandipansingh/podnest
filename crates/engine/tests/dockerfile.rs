//! Apps from a Dockerfile that a person pasted: there is no folder beside it. They need Docker.

mod world;

use podnest_actions::areas::{
    deploys::Rollback,
    services::{ChangeService, ShowDockerfile},
};
use podnest_db::{kinds::DeployState, testing::both};
use serde_json::json;
use world::{World, docker, run};

/// A site with a page that is written in the Dockerfile itself.
fn site(text: &str) -> String {
    format!(
        "FROM busybox:1.37\n\
         COPY <<EOF /www/index.html\n\
         {text}\n\
         EOF\n\
         CMD exec httpd -f -p $PORT -h /www\n"
    )
}

fn paste(id: &str, text: &str) -> ChangeService {
    let mut change = ChangeService::new(id);
    change.dockerfile = Some(text.into());
    change
}

#[test]
fn a_pasted_dockerfile_goes_live_changes_and_goes_back() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.pasted_app("shop", &site("version one")).await;
        let first = app.deploy().await;
        assert_eq!(first.state, DeployState::Ready, "{:?}", first.reason);
        assert_eq!(app.visit("/").await, (200, "version one\n".into()));
        assert_eq!((&first.commit_sha, &first.branch), (&None, &None));
        assert_eq!(first.commit_message.as_deref(), Some("A pasted Dockerfile"));

        world.act(paste(&app.id, &site("version two"))).await;
        // Nothing changes before the next deploy.
        assert_eq!(app.visit("/").await, (200, "version one\n".into()));
        let second = app.deploy().await;
        assert_eq!(second.state, DeployState::Ready, "{:?}", second.reason);
        assert_eq!(app.visit("/").await, (200, "version two\n".into()));

        world.act(Rollback { deploy_id: first.id.clone() }).await;
        world.finish().await;
        assert_eq!(app.visit("/").await, (200, "version one\n".into()));
        for (deploy, text) in [(first.id, "version one"), (second.id, "version two")] {
            let show = ShowDockerfile { id: app.id.clone(), deploy_id: Some(deploy) };
            assert_eq!(world.act(show).await.dockerfile, site(text));
        }
    }));
}

#[test]
fn a_stage_is_chosen_and_env_vars_reach_the_build() {
    run(async {
        let world = World::new().await;
        let text = format!(
            "{}FROM scratch AS other\n",
            site("$(cat /run/x)").replace(
                "FROM busybox:1.37\n",
                "FROM busybox:1.37 AS web\n\
             RUN --mount=type=secret,id=WORD mkdir /www && cp /run/secrets/WORD /www/word\n"
            )
        );
        let app = world.pasted_app("shop", &text).await;
        app.env("WORD", "sesame").await;
        app.set("build", json!({ "method": "dockerfile", "path": "Dockerfile", "stage": "web" }))
            .await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        assert_eq!(app.visit("/word").await, (200, "sesame".into()));
    });
}

#[test]
fn a_file_that_is_not_there_is_explained() {
    run(async {
        let world = World::new().await;
        // What a variable holds is only known in the build.
        let text = site("x").replace("COPY <<", "ARG FILE=app.tgz\nADD $FILE /app/\nCOPY <<");
        let app = world.pasted_app("shop", &text).await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Failed);
        let reason = deploy.reason.unwrap();
        assert!(reason.contains("app.tgz") && reason.contains("no files beside it"), "{reason}");

        // The text can hold passwords, so it does not end up in the image by itself.
        world.act(paste(&app.id, &text.replace("app.tgz", "."))).await;
        let deploy = app.deploy().await;
        assert_eq!(deploy.state, DeployState::Ready, "{:?}", deploy.reason);
        assert_eq!(docker(&["exec", &deploy.id, "sh", "-c", "ls -A /app 2>&1 || true"]).trim(), "");
    });
}
