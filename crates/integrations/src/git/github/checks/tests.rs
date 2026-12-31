use serde_json::Value;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

use super::{
    super::tests::{MAIN, github, stand_in},
    *,
};

fn suite(id: u64, slug: &str, status: &str, conclusion: Option<&str>, checks: u64) -> Value {
    json!({
        "id": id, "status": status, "conclusion": conclusion, "latest_check_runs_count": checks,
        "app": { "slug": slug, "name": if slug == ACTIONS { "GitHub Actions" } else { slug } },
    })
}

fn check(suite: u64, name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "name": name, "status": status, "conclusion": conclusion,
        "html_url": format!("https://github.test/{name}"), "check_suite": { "id": suite },
    })
}

fn run(suite: u64, event: &str, path: &str) -> Value {
    let own = json!({ "id": 1 });
    json!({
        "event": event, "path": path, "check_suite_id": suite, "repository": own,
        "head_repository": own,
    })
}

fn status(context: &str, state: &str, url: Option<&str>) -> Value {
    json!({ "context": context, "state": state, "target_url": url })
}

async fn at(server: &MockServer, place: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/api/v3/repos/acme/shop/{place}")))
        .and(query_param("page", "1"))
        .and(header("authorization", "Bearer ghs_x.y"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

struct Says {
    suites: Vec<Value>,
    checks: Vec<Value>,
    runs: Vec<Value>,
    statuses: Vec<Value>,
}

/// Name, state and address of what Podnest reads.
async fn read(says: Says) -> Vec<(String, TestState, Option<String>)> {
    let permissions = json!({ "actions": "read", "checks": "read", "statuses": "read" });
    let server = stand_in(json!({ "repositories": ["shop"], "permissions": permissions })).await;
    let commit = format!("commits/{MAIN}");
    at(&server, &format!("{commit}/check-suites"), json!({ "check_suites": says.suites })).await;
    at(&server, &format!("{commit}/check-runs"), json!({ "check_runs": says.checks })).await;
    at(&server, &format!("{commit}/status"), json!({ "statuses": says.statuses })).await;
    at(&server, "actions/runs", json!({ "workflow_runs": says.runs })).await;
    let tests = github(Some(&server.uri())).tests("acme/shop", MAIN).await.unwrap();
    tests.into_iter().map(|test| (test.name, test.state, test.url)).collect()
}

fn found(name: &str, state: TestState, url: Option<&str>) -> (String, TestState, Option<String>) {
    (name.into(), state, url.map(Into::into))
}

#[tokio::test]
async fn checks_and_statuses_are_read_with_their_names() {
    let tests = read(Says {
        suites: vec![
            suite(1, ACTIONS, "completed", Some("success"), 2),
            suite(2, ACTIONS, "completed", Some("failure"), 2),
            suite(3, "circleci-checks", "in_progress", None, 1),
            // It may write checks but never did.
            suite(4, "dependabot", "queued", None, 0),
        ],
        checks: vec![
            check(1, "style", "completed", Some("success")),
            check(2, "unit", "completed", Some("failure")),
            check(2, "build", "completed", Some("success")),
            check(3, "slow", "in_progress", None),
        ],
        runs: vec![run(1, "push", ".github/workflows/a.yml")],
        statuses: vec![
            status("ci/jenkins", "pending", Some("javascript:alert(1)")),
            status("ci/other", "error", Some("https://ci.test/1")),
            status("podnest/Shop/production/Web", "pending", None),
        ],
    })
    .await;
    assert_eq!(
        tests,
        [
            found("GitHub Actions", TestState::Passed, None),
            found("unit", TestState::Failed, Some("https://github.test/unit")),
            found("slow", TestState::Running, Some("https://github.test/slow")),
            found("ci/jenkins", TestState::Running, None),
            found("ci/other", TestState::Failed, Some("https://ci.test/1")),
        ]
    );
}

/// The second job of a workflow has no check before the first one is done.
#[tokio::test]
async fn a_workflow_runs_until_all_its_jobs_are_done() {
    let tests = read(Says {
        suites: vec![
            suite(1, ACTIONS, "in_progress", None, 1),
            suite(2, ACTIONS, "queued", None, 0),
            suite(3, ACTIONS, "completed", Some("startup_failure"), 0),
        ],
        checks: vec![check(1, "build", "completed", Some("success"))],
        runs: vec![],
        statuses: vec![],
    })
    .await;
    let actions = |state| found("GitHub Actions", state, None);
    assert_eq!(
        tests,
        [TestState::Running, TestState::Running, TestState::Failed].map(actions).to_vec()
    );
}

#[tokio::test]
async fn the_build_for_podnest_itself_is_no_test() {
    let tests = read(Says {
        suites: vec![
            suite(1, ACTIONS, "in_progress", None, 1),
            suite(2, ACTIONS, "completed", Some("failure"), 1),
            suite(3, ACTIONS, "completed", Some("success"), 1),
        ],
        checks: vec![],
        runs: vec![
            run(1, "workflow_dispatch", OWN_WORKFLOW),
            run(2, "workflow_dispatch", &format!("{OWN_WORKFLOW}@refs/heads/main")),
            run(3, "push", ".github/workflows/test.yml"),
        ],
        statuses: vec![],
    })
    .await;
    assert_eq!(tests, [found("GitHub Actions", TestState::Passed, None)]);
}

/// The newest commit of a pull request from a fork can be one of this repository. Whoever made the
/// fork must not hold back a deploy.
#[tokio::test]
async fn what_ran_for_a_fork_is_no_test() {
    let mut fork = run(1, "pull_request", ".github/workflows/a.yml");
    fork["head_repository"] = json!({ "id": 2 });
    let mut deleted = run(2, "pull_request", ".github/workflows/a.yml");
    deleted["head_repository"] = Value::Null;
    let tests = read(Says {
        suites: vec![
            suite(1, ACTIONS, "completed", Some("action_required"), 0),
            suite(2, ACTIONS, "completed", Some("failure"), 0),
            suite(3, ACTIONS, "completed", Some("success"), 1),
        ],
        checks: vec![],
        runs: vec![fork, deleted, run(3, "push", ".github/workflows/a.yml")],
        statuses: vec![],
    })
    .await;
    assert_eq!(tests, [found("GitHub Actions", TestState::Passed, None)]);
}

#[tokio::test]
async fn a_skipped_test_did_not_pass() {
    let tests = read(Says {
        suites: vec![
            suite(1, ACTIONS, "completed", Some("skipped"), 1),
            suite(2, "bot", "completed", Some("neutral"), 1),
        ],
        checks: vec![check(1, "unit", "completed", Some("skipped"))],
        runs: vec![],
        statuses: vec![],
    })
    .await;
    let skipped = |name| found(name, TestState::Skipped, None);
    assert_eq!(tests, [skipped("GitHub Actions"), skipped("bot")]);
}

#[tokio::test]
async fn a_missing_permission_is_explained() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": 7 })))
        .mount(&server)
        .await;
    let words = "The permissions requested are not granted to this installation.";
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({ "message": words })))
        .mount(&server)
        .await;
    let error = github(Some(&server.uri())).tests("acme/shop", MAIN).await.unwrap_err();
    assert!(error.public_message().contains("Set Checks to read-only"), "{error}");
}
