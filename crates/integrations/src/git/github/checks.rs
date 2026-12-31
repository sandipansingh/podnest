//! Whether the tests of a commit passed:
//! <https://docs.github.com/en/rest/checks/suites>,
//! <https://docs.github.com/en/rest/checks/runs>,
//! <https://docs.github.com/en/rest/commits/statuses>
//!
//! GitHub Actions and most other services write "checks", some older ones "statuses". A workflow has
//! one suite of checks. Its jobs appear one after another, so only the suite says that all are done.

use std::collections::HashSet;

use podnest_core::{Error, Result, Secret};
use reqwest::Method;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;

use super::{GitHub, is_commit, split};
use crate::git::{CommitTest, OWN_STATUS, TestState};

const PAGE: usize = 100;
/// More tests than these are no tests of one commit.
const MOST_PAGES: usize = 10;
const ACTIONS: &str = "github-actions";
/// The workflow that builds an app for Podnest. It runs because of a deploy, so a deploy that waits
/// for it would wait for itself.
const OWN_WORKFLOW: &str = ".github/workflows/podnest.yml";
const LONGEST_NAME: usize = 100;

#[derive(Deserialize)]
struct Suites {
    check_suites: Vec<Suite>,
}

#[derive(Deserialize)]
struct Suite {
    id: u64,
    status: Option<String>,
    conclusion: Option<String>,
    latest_check_runs_count: u64,
    app: Option<App>,
}

#[derive(Deserialize)]
struct App {
    slug: Option<String>,
    name: String,
}

#[derive(Deserialize)]
struct Checks {
    check_runs: Vec<Check>,
}

#[derive(Deserialize)]
struct Check {
    name: String,
    status: String,
    conclusion: Option<String>,
    html_url: Option<String>,
    check_suite: Option<Numbered>,
}

#[derive(Deserialize)]
struct Numbered {
    id: u64,
}

#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    event: String,
    path: String,
    check_suite_id: Option<u64>,
    repository: Numbered,
    /// Where the commit came from. Empty if that fork is gone.
    head_repository: Option<Numbered>,
}

impl Run {
    /// Podnest's own build, or what ran for a pull request from a fork. Whoever made a fork must not
    /// hold back a deploy.
    fn is_no_test(&self) -> bool {
        let is_own =
            self.event == "workflow_dispatch" && self.path.split('@').next() == Some(OWN_WORKFLOW);
        is_own || self.head_repository.as_ref().is_none_or(|head| head.id != self.repository.id)
    }
}

#[derive(Deserialize)]
struct Combined {
    statuses: Vec<Status>,
}

#[derive(Deserialize)]
struct Status {
    context: String,
    state: String,
    target_url: Option<String>,
}

fn state(status: Option<&str>, conclusion: Option<&str>) -> TestState {
    match (status, conclusion) {
        (Some("completed"), Some("success")) => TestState::Passed,
        (Some("completed"), Some("neutral" | "skipped")) => TestState::Skipped,
        (Some("completed"), Some(_)) => TestState::Failed,
        _ => TestState::Running,
    }
}

fn test(name: &str, state: TestState, url: Option<String>) -> CommitTest {
    CommitTest {
        name: name.chars().take(LONGEST_NAME).collect(),
        state,
        // Whoever writes a status chooses its address, and people click on it.
        url: url.filter(|url| url.starts_with("https://") || url.starts_with("http://")),
    }
}

impl Suite {
    fn is_of_actions(&self) -> bool {
        self.app.as_ref().is_some_and(|app| app.slug.as_deref() == Some(ACTIONS))
    }

    /// Every app that may write checks gets a suite for each commit, also if it never writes one.
    fn counts(&self) -> bool {
        self.latest_check_runs_count > 0 || self.is_of_actions()
    }
}

impl GitHub {
    pub(super) async fn tests_of(&self, repo: &str, commit: &str) -> Result<Vec<CommitTest>> {
        let (owner, name) = split(repo)?;
        if !is_commit(commit) {
            return Err(Error::not_found("commit"));
        }
        let wanted = json!({ "actions": "read", "checks": "read", "statuses": "read" });
        let token = self.token_for(owner, name, wanted).await.map_err(|error| match error {
            // What GitHub answers if the app lacks one of them. Only the first team sees its words.
            Error::Conflict { message }
                if message.contains("permissions requested") || message.contains("error 422") =>
            {
                Error::conflict(
                    "Podnest's app at GitHub may not read the tests yet. Open the app's settings at \
                     GitHub, then Permissions. Set Checks to read-only, save, and accept the new \
                     permission where the app is installed.",
                )
            }
            error => error,
        })?;
        let commits = ["repos", owner, name, "commits", commit];
        let at = |last: &'static str| [&commits[..], &[last]].concat();

        let mut suites =
            self.pages(&at("check-suites"), &[], &token, |page: Suites| page.check_suites).await?;
        suites.retain(Suite::counts);
        if suites.iter().any(Suite::is_of_actions) {
            let path = ["repos", owner, name, "actions", "runs"];
            let of_commit = [("head_sha", commit)];
            let runs = self.pages(&path, &of_commit, &token, |page: Runs| page.workflow_runs);
            let others: HashSet<_> = runs
                .await?
                .iter()
                .filter(|run| run.is_no_test())
                .filter_map(|run| run.check_suite_id)
                .collect();
            suites.retain(|suite| !others.contains(&suite.id));
        }

        let mut tests = Vec::new();
        let suite_state =
            |suite: &Suite| state(suite.status.as_deref(), suite.conclusion.as_deref());
        let is_open = |state| matches!(state, TestState::Running | TestState::Failed);
        // The names are only needed for what did not pass.
        let mut checks = Vec::new();
        if suites.iter().any(|suite| is_open(suite_state(suite))) {
            let path = at("check-runs");
            checks = self.pages(&path, &[], &token, |page: Checks| page.check_runs).await?;
        }
        for suite in suites {
            let whole = suite_state(&suite);
            let mut named = Vec::new();
            if is_open(whole) {
                for check in &checks {
                    let state = state(Some(&check.status), check.conclusion.as_deref());
                    // A running workflow can have a failed job already.
                    if check.check_suite.as_ref().is_some_and(|its| its.id == suite.id)
                        && is_open(state)
                        && (whole == TestState::Running || state == TestState::Failed)
                    {
                        named.push(test(&check.name, state, check.html_url.clone()));
                    }
                }
            }
            if !named.iter().any(|test| test.state == whole) {
                let app = suite.app.as_ref().map_or("Tests", |app| &app.name);
                named.push(test(app, whole, None));
            }
            tests.append(&mut named);
        }

        let list = |page: Combined| page.statuses;
        for status in self.pages(&at("status"), &[], &token, list).await? {
            if status.context.starts_with(OWN_STATUS) {
                continue;
            }
            let state = match status.state.as_str() {
                "success" => TestState::Passed,
                "pending" => TestState::Running,
                _ => TestState::Failed,
            };
            tests.push(test(&status.context, state, status.target_url));
        }
        Ok(tests)
    }

    /// Every page of a list, with as few questions as possible, because this is asked often.
    async fn pages<T: DeserializeOwned, I>(
        &self,
        path: &[&str],
        query: &[(&str, &str)],
        token: &Secret,
        items: impl Fn(T) -> Vec<I>,
    ) -> Result<Vec<I>> {
        let mut all = Vec::new();
        for page in 1..=MOST_PAGES {
            let request = self
                .request(Method::GET, path, token)?
                .query(query)
                .query(&[("per_page", PAGE), ("page", page)]);
            let page = items(self.http.json(request).await?);
            let last = page.len() < PAGE;
            all.extend(page);
            if last {
                return Ok(all);
            }
        }
        // A part of them could hide one that failed.
        Err(Error::conflict("This commit has too many tests at GitHub."))
    }
}

#[cfg(test)]
mod tests;
