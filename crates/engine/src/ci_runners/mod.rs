//! Runs GitHub Actions jobs on own servers.
//!
//! Each job gets a container of its own, which is thrown away. It has no Docker and no folder of
//! the server, its network reaches only the internet, and its memory, CPU and time are limited.
//!
//! GitHub decides which waiting job a runner gets, so a job from a fork can take one that was
//! started for another job. That is why `job-started.sh` looks again inside the container. GitHub's
//! program runs it before anything from the repository, and fails the job if it says no.

mod place;

use std::collections::HashMap;

use podnest_actions::{
    areas::{
        ci_runners::{self, CiRunnerSetup, State, USUAL_LABELS},
        repo_ids::Known,
    },
    instance_team,
};
use podnest_core::{ContainerSpec, Error, Extras, Result, Secret, new_id};
use podnest_integrations::git::{GitHost, JobHost, WaitingJob};

use crate::{
    Engine, git,
    host::{ContainerState, Host},
    work::Every,
};

/// On the container of a job. It holds the ID of the setup.
pub const RUNNER: &str = "dev.podnest.ci_runner";
/// The number that GitHub gave it.
const NUMBER: &str = "dev.podnest.ci_runner_number";
/// When it started, in milliseconds.
const SINCE: &str = "dev.podnest.ci_runner_since";

/// GitHub's own program, in GitHub's own image.
const IMAGE: &str = "ghcr.io/actions/actions-runner:latest";
/// How long one may wait for its job. Somebody can cancel the job in the meantime.
const IDLE_MS: i64 = 5 * 60 * 1000;
/// As long as on GitHub's own machines.
const LONGEST_MS: i64 = 6 * 60 * 60 * 1000;

const START: &str = include_str!("start.sh");
const JOB_STARTED: &str = include_str!("job-started.sh");
const NO_DOCKER: &str = include_str!("docker.sh");

inventory::submit! {
    Every {
        name: "ci_runners",
        seconds: 30,
        run: |engine| Box::pin(async move { look(&engine, &image()).await }),
    }
}

/// `PODNEST_CI_RUNNER_IMAGE` replaces GitHub's image, for servers that must use a mirror.
fn image() -> String {
    let own = std::env::var("PODNEST_CI_RUNNER_IMAGE").ok().filter(|image| !image.is_empty());
    own.unwrap_or_else(|| IMAGE.to_owned())
}

/// Starts runners for the jobs that wait, and removes those that are done.
pub async fn look(engine: &Engine, image: &str) -> Result<()> {
    let db = engine.cx.db.read();
    let setups = ci_runners::all(db).await?;
    let mut states: HashMap<_, _> = ci_runners::states(db).await?.into_iter().collect();
    for (id, setup) in setups {
        let old = states.remove(&id);
        let mut state = old.clone().unwrap_or_default();
        // The next look is soon, and one that has a problem must not keep the others waiting.
        state.problem = match serve(engine, &id, &setup, image, &mut state).await {
            Ok(problem) => problem,
            Err(error) => {
                tracing::warn!("no jobs for {}: {error}", setup.repo);
                Some(error.public_message())
            }
        };
        if old.as_ref() != Some(&state) {
            save(engine, &id, Some(&state)).await?;
        }
    }
    // A person deleted these.
    for (id, state) in states {
        match clear(engine, &id, &state).await {
            Ok(()) => save(engine, &id, None).await?,
            Err(error) => tracing::warn!("jobs of a deleted runner may still run: {error}"),
        }
    }
    Ok(())
}

async fn save(engine: &Engine, id: &str, state: Option<&State>) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    ci_runners::save_state(&tx, id, state).await?;
    tx.commit().await
}

/// Ends everything of a setup on the server it was on.
async fn clear(engine: &Engine, id: &str, state: &State) -> Result<()> {
    let Some(server_id) = &state.server_id else { return Ok(()) };
    let host = engine.host(server_id).await?;
    for container in containers(&*host, id).await? {
        host.remove(&container.id).await?;
    }
    Ok(())
}

async fn containers(host: &dyn Host, id: &str) -> Result<Vec<ContainerState>> {
    let all = host.list().await?.into_iter();
    Ok(all.filter(|one| one.labels.get(RUNNER).is_some_and(|of| of == id)).collect())
}

/// Returns why no job can start now, if there is a reason.
async fn serve(
    engine: &Engine,
    id: &str,
    setup: &CiRunnerSetup,
    image: &str,
    state: &mut State,
) -> Result<Option<String>> {
    if state.server_id.as_ref() != Some(&setup.server_id) {
        clear(engine, id, state).await?;
        // The range may be in use on the other server.
        *state = State {
            server_id: Some(setup.server_id.clone()),
            known: state.known.take(),
            ..State::default()
        };
        // Saved first, so that whatever starts now is found again.
        save(engine, id, Some(state)).await?;
    }
    let host = engine.host(&setup.server_id).await?;
    let now = engine.cx.clock.now_ms();
    let age = |one: &ContainerState| {
        let since = one.labels.get(SINCE).and_then(|since| since.parse::<i64>().ok());
        now - since.unwrap_or_default()
    };
    // A job can write as much as it likes, and the apps need the disk too.
    let full = host.disk().await?.is_full();
    let mut there = Vec::new();
    for container in containers(&*host, id).await? {
        if !container.running || full || age(&container) > LONGEST_MS {
            host.remove(&container.id).await?;
        } else {
            there.push(container);
        }
    }
    state.running = there.len() as u32;
    if full {
        let message = "The server's disk is almost full, so no job runs. Free some space first.";
        return Ok(Some(message.to_owned()));
    }

    let team_id = instance_team(engine.cx.db.read()).await?;
    let connection = git::host(engine, &team_id, &setup.connection_id).await?;
    let github =
        connection.jobs().ok_or_else(|| Error::conflict("This works only with GitHub."))?;
    let idle = idle(&*host, github, setup, &mut there, |one| age(one) > IDLE_MS).await;
    state.running = there.len() as u32;
    let idle = idle?;
    let is_new =
        !state.known.as_ref().is_some_and(|it| it.is_at(&setup.connection_id, &setup.repo));
    if is_new {
        state.known = None;
        check_repo(&*connection, setup, state).await?;
    }
    let waiting = github.waiting(&setup.repo).await?;
    let waiting = waiting.iter().filter(|job| is_ours(job, &setup.label)).count();
    let free = (setup.at_once as usize).saturating_sub(there.len());
    let wanted = free.min(waiting.saturating_sub(idle));
    if wanted > 0 && !is_new {
        check_repo(&*connection, setup, state).await?;
    }
    for _ in 0..wanted {
        place::prepare(engine, &*host, id, image, state).await?;
        start(engine, &*host, github, id, setup).await?;
        state.running += 1;
    }
    Ok(None)
}

/// Remembers which repository this is, and refuses another one that has its name now.
async fn check_repo(host: &dyn GitHost, setup: &CiRunnerSetup, state: &mut State) -> Result<()> {
    let Some(id) = host.repo_id(&setup.repo).await? else { return Ok(()) };
    let (connection_id, repo) = (setup.connection_id.clone(), setup.repo.clone());
    let known = state.known.get_or_insert_with(|| Known { connection_id, repo, id: id.clone() });
    if known.id == id {
        return Ok(());
    }
    let message = format!(
        "{} is another repository than before. The old one was renamed or deleted, and this one has \
         its name now. If you want to run its jobs, delete this runner and make a new one.",
        setup.repo,
    );
    Err(Error::conflict(message))
}

fn is_ours(job: &WaitingJob, label: &str) -> bool {
    let is = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    job.labels.iter().any(|name| is(name, label))
        && job
            .labels
            .iter()
            .all(|name| is(name, label) || USUAL_LABELS.iter().any(|usual| is(name, usual)))
}

/// How many wait for a job. Those that wait for too long are removed.
async fn idle(
    host: &dyn Host,
    github: &dyn JobHost,
    setup: &CiRunnerSetup,
    there: &mut Vec<ContainerState>,
    is_old: impl Fn(&ContainerState) -> bool,
) -> Result<usize> {
    if there.is_empty() {
        return Ok(0);
    }
    let known = github.runners(&setup.repo).await?;
    let mut idle = 0;
    for container in std::mem::take(there) {
        let busy = known.iter().any(|runner| runner.name == container.name && runner.busy);
        if busy || !is_old(&container) {
            idle += usize::from(!busy);
            there.push(container);
            continue;
        }
        // GitHub refuses this if the runner got a job a moment ago. Then it goes on.
        let number = container.labels.get(NUMBER).and_then(|number| number.parse().ok());
        if let Some(number) = number
            && let Err(error) = github.remove_runner(&setup.repo, number).await
        {
            tracing::warn!("{} stays: {error}", container.name);
            there.push(container);
            continue;
        }
        host.remove(&container.id).await?;
    }
    Ok(idle)
}

async fn start(
    engine: &Engine,
    host: &dyn Host,
    github: &dyn JobHost,
    id: &str,
    setup: &CiRunnerSetup,
) -> Result<()> {
    let name = new_id("ci");
    let mut labels: Vec<String> = USUAL_LABELS.map(str::to_owned).into();
    labels.push(setup.label.clone());
    let runner = github.add_runner(&setup.repo, &name, &labels).await?;
    let now = engine.cx.clock.now_ms();
    let spec = spec(id, name, setup, runner.id, runner.config, now);
    if let Err(error) = host.start(&spec).await {
        // Otherwise GitHub waits for it for a day.
        if let Err(error) = github.remove_runner(&setup.repo, runner.id).await {
            tracing::warn!("a runner stays at GitHub: {error}");
        }
        return Err(error);
    }
    Ok(())
}

fn spec(
    id: &str,
    name: String,
    setup: &CiRunnerSetup,
    number: u64,
    config: Secret,
    now: i64,
) -> ContainerSpec {
    let text = |text: &str| text.to_owned();
    ContainerSpec {
        name,
        image: text(place::IMAGE_NAME),
        env: [
            (text("ACTIONS_RUNNER_INPUT_JITCONFIG"), config),
            // Workflows install programs with sudo, which gives no rights in this container unless
            // they are there already. It still has fewer than Docker's usual ones.
            (text("RUNNER_ALLOW_RUNASROOT"), Secret::from("1")),
        ]
        .into(),
        entrypoint: Some(vec![text("bash"), text("-c")]),
        command: Some([START, "start", JOB_STARTED, NO_DOCKER].map(text).into()),
        environment_id: text(id),
        memory_mb: setup.memory_mb,
        cpu_milli: Some(setup.cpu_milli),
        labels: [
            (text(RUNNER), text(id)),
            (text(NUMBER), number.to_string()),
            (text(SINCE), now.to_string()),
        ]
        .into(),
        // After its one job it is of no more use.
        restart: false,
        extras: Extras { user: Some(text("0")), init: true, ..Extras::default() },
        ..ContainerSpec::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_jobs_that_ask_for_this_runner_count() {
        let job = |labels: &[&str]| WaitingJob {
            id: 1,
            labels: labels.iter().map(|label| label.to_string()).collect(),
        };
        assert!(is_ours(&job(&["podnest"]), "podnest"));
        assert!(is_ours(&job(&["self-hosted", "Linux", "Podnest"]), "podnest"));
        assert!(!is_ours(&job(&["self-hosted"]), "podnest"));
        assert!(!is_ours(&job(&["podnest", "gpu"]), "podnest"));
        assert!(!is_ours(&job(&["ubuntu-latest"]), "podnest"));
        assert!(!is_ours(&job(&[]), "podnest"));
    }
}
