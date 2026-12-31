//! Does something in a sandbox: a command, or a file to write or read.
//!
//! The code in there can do what it wants with everything it can reach, also with the programs that
//! are used here. So nothing it says is believed, and everything has a limit for time and size.

use std::{collections::BTreeMap, time::Duration};

use anyhow::anyhow;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use bollard::{
    Docker,
    container::LogOutput,
    exec::{CreateExecOptions, StartExecOptions, StartExecResults},
};
use podnest_actions::areas::sandboxes::{FOLDER, LARGEST_FILE, OPEN_RUNS, RUN};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{sandbox_runs, sandboxes},
    kinds::{SandboxRunKind, SandboxRunState, SandboxState},
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, sea_query::Expr},
};
use tokio::{io::AsyncWriteExt, time::timeout};

use super::{container, docker_error, end, find, name_of, reason};
use crate::{Engine, crons::output::Output, host::Running, work::Handler};

/// `$1` is the ID of the run and `$2` the command. The last line says how it ended. Without it,
/// something left in the background would hold the run open.
const COMMAND: &str = r#"/bin/sh -c "$2" </dev/null 2>&1
printf '\n%s %s\n' "$1" "$?""#;
const WRITE: &str = r#"mkdir -p -- "$(dirname -- "$1")" && cat > "$1""#;
const READ: &str = r#"head -c "$2" -- "$1""#;
/// Everything that runs as this user, which is all of it.
const KILL: &str = "kill -9 -1; kill -9 -1; exit 0";
const KILL_LIMIT: Duration = Duration::from_secs(10);
/// Only the end of it is kept. After this much, the command is stopped.
const MOST_OUTPUT: usize = 10 * 1024 * 1024;
const MOST_ERRORS: usize = 4 * 1024;
/// How many runs of a sandbox are kept.
const KEPT: u64 = 50;

inventory::submit! {
    Handler {
        kind: JobKind::Sandbox,
        name: RUN,
        run: |engine, job, _stop| Box::pin(async move { run(&engine, &job).await }),
    }
}

/// How a run ended.
#[derive(Default)]
struct Ended {
    exit_code: Option<i64>,
    /// Why it failed.
    message: Option<String>,
    output: Option<String>,
    is_base64: bool,
}

impl Ended {
    fn failed(message: impl Into<String>) -> Self {
        Self { message: Some(message.into()), ..Self::default() }
    }
}

async fn run(engine: &Engine, job: &Job) -> Result<()> {
    let id = job.payload["id"].as_str().unwrap_or_default();
    let run = sandbox_runs::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
    let Some(run) = run.filter(|run| OPEN_RUNS.contains(&run.state)) else { return Ok(()) };
    let Some(sandbox) = find(engine, &run.sandbox_id).await? else { return Ok(()) };
    let ended = match work(engine, &sandbox, &run).await {
        Ok(ended) => ended,
        Err(error) => Ended::failed(reason(&error, &sandbox.id)),
    };
    save(engine, &run, ended).await
}

async fn work(
    engine: &Engine,
    sandbox: &sandboxes::Model,
    run: &sandbox_runs::Model,
) -> Result<Ended> {
    if sandbox.state != SandboxState::Running {
        return Ok(Ended::failed("The sandbox has ended."));
    }
    let [_, docker] = engine.host(&sandbox.server_id).await?.for_sandboxes().await?;
    let inside = Inside { docker, name: name_of(&sandbox.id), user: container::user(&sandbox.id) };
    if run.state == SandboxRunState::Running {
        // It is never started again, because nobody knows how far it came.
        inside.kill_all(engine, &sandbox.id).await?;
        return Ok(Ended::failed("Podnest restarted while it ran, so it was stopped."));
    }
    begin(engine, run).await?;
    let limit = Duration::from_secs(run.seconds.max(1) as u64);
    let result = match run.kind {
        SandboxRunKind::Command => timeout(limit, inside.command(run)).await,
        SandboxRunKind::Write => timeout(limit, inside.write(run)).await,
        SandboxRunKind::Read => timeout(limit, inside.read(run)).await,
    };
    let (ended, stop) = match result {
        Err(_) => {
            let unit = if run.seconds == 1 { "second" } else { "seconds" };
            let message =
                format!("It was stopped, because it took longer than {} {unit}.", run.seconds);
            (Ended::failed(message), true)
        }
        Ok(result) => result?,
    };
    if stop {
        inside.kill_all(engine, &sandbox.id).await?;
    }
    Ok(ended)
}

async fn begin(engine: &Engine, run: &sandbox_runs::Model) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    sandbox_runs::Entity::update_many()
        .col_expr(sandbox_runs::Column::State, Expr::value(SandboxRunState::Running))
        .col_expr(sandbox_runs::Column::StartedAt, Expr::value(engine.cx.clock.now_ms()))
        .filter(sandbox_runs::Column::Id.eq(&run.id))
        .exec(&*tx)
        .await?;
    tx.commit().await
}

async fn save(engine: &Engine, run: &sandbox_runs::Model, ended: Ended) -> Result<()> {
    let state =
        if ended.message.is_none() { SandboxRunState::Done } else { SandboxRunState::Failed };
    let tx = engine.cx.db.begin_write().await?;
    sandbox_runs::Entity::update_many()
        .col_expr(sandbox_runs::Column::State, Expr::value(state))
        .col_expr(sandbox_runs::Column::Input, Expr::value(None::<String>))
        .col_expr(sandbox_runs::Column::ExitCode, Expr::value(ended.exit_code))
        .col_expr(sandbox_runs::Column::Message, Expr::value(ended.message))
        .col_expr(sandbox_runs::Column::Output, Expr::value(ended.output))
        .col_expr(sandbox_runs::Column::IsBase64, Expr::value(ended.is_base64))
        .col_expr(sandbox_runs::Column::FinishedAt, Expr::value(engine.cx.clock.now_ms()))
        .filter(sandbox_runs::Column::Id.eq(&run.id))
        .filter(sandbox_runs::Column::State.is_in(OPEN_RUNS))
        .exec(&*tx)
        .await?;
    let old: Vec<String> = sandbox_runs::Entity::find()
        .select_only()
        .column(sandbox_runs::Column::Id)
        .filter(sandbox_runs::Column::SandboxId.eq(&run.sandbox_id))
        .filter(sandbox_runs::Column::State.is_not_in(OPEN_RUNS))
        .order_by_desc(sandbox_runs::Column::Id)
        .offset(KEPT)
        .limit(1000)
        .into_tuple()
        .all(&*tx)
        .await?;
    if !old.is_empty() {
        let old = sandbox_runs::Column::Id.is_in(old);
        sandbox_runs::Entity::delete_many().filter(old).exec(&*tx).await?;
    }
    tx.commit().await
}

/// The inside of one sandbox.
struct Inside {
    docker: Docker,
    name: String,
    user: String,
}

impl Inside {
    async fn start(&self, script: &str, values: &[&str], input: bool) -> Result<Running> {
        let command =
            ["/bin/sh", "-c", script, "podnest"].into_iter().chain(values.iter().copied());
        let options = CreateExecOptions {
            attach_stdin: Some(input),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            cmd: Some(command.map(str::to_owned).collect()),
            env: Some(vec![format!("HOME={FOLDER}")]),
            user: Some(self.user.clone()),
            working_dir: Some(FOLDER.to_owned()),
            privileged: Some(false),
            ..Default::default()
        };
        let exec = self.docker.create_exec(&self.name, options).await.map_err(gone)?;
        match self.docker.start_exec(&exec.id, None::<StartExecOptions>).await.map_err(gone)? {
            StartExecResults::Attached { output, input } => {
                Ok(Running { docker: self.docker.clone(), id: exec.id, output, input })
            }
            StartExecResults::Detached => {
                Err(anyhow!("Docker did not attach to the command").into())
            }
        }
    }

    /// The second value says whether everything has to be stopped.
    async fn command(&self, run: &sandbox_runs::Model) -> Result<(Ended, bool)> {
        let mut running = self.start(COMMAND, &[&run.id, &run.what], false).await?;
        let (mut output, mut size) = (Output::new(&run.id), 0);
        let mut code = None;
        while let Some(part) = running.next().await.map_err(docker_error)? {
            let bytes = part.into_bytes();
            size += bytes.len();
            code = output.push(&bytes);
            if code.is_some() || size > MOST_OUTPUT {
                break;
            }
        }
        let output = Some(output.finish(&BTreeMap::new()));
        Ok(match code {
            Some(0) => (Ended { exit_code: code, output, ..Ended::default() }, false),
            Some(number) => {
                let message = Some(format!("The command ended with code {number}."));
                (Ended { exit_code: code, message, output, ..Ended::default() }, false)
            }
            None if size > MOST_OUTPUT => {
                let failed = Ended::failed("It was stopped, because it wrote more than 10 MB.");
                (Ended { output, ..failed }, true)
            }
            None => {
                let message = "It was cut off. Mostly this happens when it needs more memory than \
                               the sandbox has.";
                (Ended { output, ..Ended::failed(message) }, true)
            }
        })
    }

    async fn write(&self, run: &sandbox_runs::Model) -> Result<(Ended, bool)> {
        let content = BASE64_STANDARD.decode(run.input.as_deref().unwrap_or_default());
        let content = content.map_err(|_| Error::invalid("content", "This is not base64."))?;
        let mut running = self.start(WRITE, &[&run.what], true).await?;
        let mut input = std::mem::replace(&mut running.input, Box::pin(tokio::io::sink()));
        let send = async {
            // If it stops reading, its exit code says why.
            let _ = input.write_all(&content).await;
            let _ = input.shutdown().await;
        };
        let (_, read) = tokio::join!(send, collect(&mut running, 0));
        Ok((read?.1, false))
    }

    async fn read(&self, run: &sandbox_runs::Model) -> Result<(Ended, bool)> {
        // One more, to see that it is too large.
        let most = LARGEST_FILE + 1;
        let mut running = self.start(READ, &[&run.what, &most.to_string()], false).await?;
        let (content, ended) = collect(&mut running, most).await?;
        if ended.message.is_some() {
            return Ok((ended, false));
        }
        if content.len() > LARGEST_FILE {
            let message = "This file has more than 1 MB. Read it in parts, with a command.";
            return Ok((Ended::failed(message), false));
        }
        // PostgreSQL refuses a text with a zero byte.
        let (output, is_base64) = match String::from_utf8(content) {
            Ok(text) if !text.contains('\0') => (text, false),
            Ok(text) => (BASE64_STANDARD.encode(text), true),
            Err(error) => (BASE64_STANDARD.encode(error.as_bytes()), true),
        };
        Ok((Ended { output: Some(output), is_base64, ..ended }, false))
    }

    /// Stops everything the code started. If that does not work, the whole sandbox ends.
    async fn kill_all(&self, engine: &Engine, id: &str) -> Result<()> {
        let kill = async {
            let mut running = self.start(KILL, &[], false).await?;
            while running.next().await.map_err(docker_error)?.is_some() {}
            running.exit_code().await
        };
        match timeout(KILL_LIMIT, kill).await {
            Ok(Ok(0)) => Ok(()),
            _ => end(engine, id, "It ended, because a command in it could not be stopped.").await,
        }
    }
}

/// Reads up to `most` bytes, and how a short command ended.
async fn collect(running: &mut Running, most: usize) -> Result<(Vec<u8>, Ended)> {
    let (mut content, mut errors) = (Vec::new(), Vec::new());
    let mut read = 0;
    while let Some(part) = running.next().await.map_err(docker_error)? {
        let (to, most, bytes) = match part {
            LogOutput::StdErr { message } => (&mut errors, MOST_ERRORS, message),
            part => (&mut content, most, part.into_bytes()),
        };
        read += bytes.len();
        if read > MOST_OUTPUT {
            return Err(Error::conflict("It wrote too much."));
        }
        let room = most.saturating_sub(to.len()).min(bytes.len());
        to.extend_from_slice(&bytes[..room]);
    }
    let code = running.exit_code().await?;
    let errors = String::from_utf8_lossy(&errors).replace('\0', "");
    let message = (code != 0).then(|| match errors.trim() {
        "" => format!("It did not work, with code {code}."),
        errors => format!("It did not work: {errors}"),
    });
    Ok((content, Ended { exit_code: Some(code), message, ..Ended::default() }))
}

/// Docker answers with one of these when the container does not run any more.
fn gone(error: bollard::errors::Error) -> Error {
    use bollard::errors::Error::DockerResponseServerError;
    match error {
        DockerResponseServerError { status_code: 404 | 409, .. } => {
            Error::conflict("The sandbox has ended.")
        }
        error => docker_error(error),
    }
}
