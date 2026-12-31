//! GitHub Actions jobs on own machines:
//! <https://docs.github.com/en/rest/actions/self-hosted-runners>,
//! <https://docs.github.com/en/rest/actions/workflow-jobs>

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret};
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;

use super::{GitHub, Named, split};
use crate::git::{JobHost, NewRunner, Runner, WaitingJob};

/// GitHub allows 5,000 questions an hour, and each run needs one of its own.
const MOST_RUNS: usize = 10;
/// Every repository has this group, and outside of organizations it is the only one.
const DEFAULT_GROUP: u64 = 1;

#[derive(Deserialize)]
struct RunsAnswer {
    workflow_runs: Vec<RunAnswer>,
}

#[derive(Deserialize)]
struct RunAnswer {
    id: u64,
    /// Empty if the fork was deleted.
    head_repository: Option<Named>,
}

#[derive(Deserialize)]
struct JobsAnswer {
    jobs: Vec<JobAnswer>,
}

#[derive(Deserialize)]
struct JobAnswer {
    id: u64,
    status: String,
    labels: Vec<String>,
}

#[derive(Deserialize)]
struct RunnersAnswer {
    runners: Vec<Runner>,
}

#[derive(Deserialize)]
struct NewRunnerAnswer {
    runner: Numbered,
    encoded_jit_config: Secret,
}

#[derive(Deserialize)]
struct Numbered {
    id: u64,
}

impl GitHub {
    /// A token that may read jobs and change the runners of one repository.
    async fn runners_token(&self, owner: &str, name: &str) -> Result<Secret> {
        let wanted = json!({ "actions": "read", "administration": "write" });
        self.token_for(owner, name, wanted).await.map_err(|error| match error {
            // What GitHub answers if the app lacks one of them.
            Error::Conflict { message } if message.contains("permissions requested") => {
                Error::conflict(
                    "Podnest's app at GitHub may not add runners yet. Open the app's settings at \
                     GitHub, then Permissions. Set Actions to read and Administration to read and \
                     write, save, and accept the new permissions.",
                )
            }
            error => error,
        })
    }
}

#[async_trait]
impl JobHost for GitHub {
    async fn waiting(&self, repo: &str) -> Result<Vec<WaitingJob>> {
        let (owner, name) = split(repo)?;
        let token = self.runners_token(owner, name).await?;
        let mut waiting = Vec::new();
        // A run whose first job is done can have others that wait.
        for state in ["queued", "in_progress"] {
            let path = ["repos", owner, name, "actions", "runs"];
            let request = self
                .request(Method::GET, &path, &token)?
                .query(&[("status", state), ("per_page", "100")]);
            let runs: RunsAnswer = self.http.json(request).await?;
            // Left out before anything is counted, so that strangers cannot fill the places.
            let own = |run: &RunAnswer| {
                let head = run.head_repository.as_ref();
                head.is_some_and(|head| head.full_name.eq_ignore_ascii_case(repo))
            };
            // GitHub names the newest first, but the oldest have waited longest.
            for run in runs.workflow_runs.into_iter().rev().filter(own).take(MOST_RUNS) {
                let id = run.id.to_string();
                let path = ["repos", owner, name, "actions", "runs", &id, "jobs"];
                let request =
                    self.request(Method::GET, &path, &token)?.query(&[("per_page", "100")]);
                let jobs: JobsAnswer = self.http.json(request).await?;
                let jobs = jobs.jobs.into_iter().filter(|job| job.status == "queued");
                waiting.extend(jobs.map(|job| WaitingJob { id: job.id, labels: job.labels }));
            }
        }
        // A run that started in between is in both lists.
        waiting.sort_by_key(|job| job.id);
        waiting.dedup_by_key(|job| job.id);
        Ok(waiting)
    }

    async fn runners(&self, repo: &str) -> Result<Vec<Runner>> {
        let (owner, name) = split(repo)?;
        let token = self.runners_token(owner, name).await?;
        let list = |page: RunnersAnswer| page.runners;
        self.all(&["repos", owner, name, "actions", "runners"], &token, list).await
    }

    async fn add_runner(&self, repo: &str, name: &str, labels: &[String]) -> Result<NewRunner> {
        let (owner, repo) = split(repo)?;
        let token = self.runners_token(owner, repo).await?;
        let path = ["repos", owner, repo, "actions", "runners", "generate-jitconfig"];
        let body = json!({ "name": name, "runner_group_id": DEFAULT_GROUP, "labels": labels });
        let request = self.request(Method::POST, &path, &token)?.json(&body);
        let answer: NewRunnerAnswer = self.http.json(request).await?;
        Ok(NewRunner { id: answer.runner.id, config: answer.encoded_jit_config })
    }

    async fn remove_runner(&self, repo: &str, id: u64) -> Result<()> {
        let (owner, name) = split(repo)?;
        let token = self.runners_token(owner, name).await?;
        let path = ["repos", owner, name, "actions", "runners", &id.to_string()];
        match self.http.send(self.request(Method::DELETE, &path, &token)?).await {
            // GitHub removes one by itself after its job.
            Err(Error::NotFound { .. }) => Ok(()),
            result => result.map(drop),
        }
    }
}
