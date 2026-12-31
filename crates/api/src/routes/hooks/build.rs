//! Calls of a workflow that builds an app on GitHub's machines. The steps are described in
//! `podnest_actions::areas::github_builds`.
//!
//! Each call holds a token that GitHub signed for this run. It must be made for exactly this deploy,
//! by the workflow file of Podnest, on the app's own branch.

use std::{fmt::Write, time::Duration};

use axum::{
    Json,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use podnest_actions::{
    Actor, Change,
    areas::{
        connections::{find_in_team, open},
        deploys::open_env,
        github_builds::{Folder, WORKFLOW, address, answered, is_waiting},
        services::{Found, SourceSpec},
    },
    record,
};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::{entities::deploys, sea_orm::EntityTrait};
use podnest_integrations::git::{GitHost, Workflow};
use tokio::{
    fs::File,
    io::AsyncWriteExt,
    time::{Instant, timeout},
};
use utoipa_axum::routes;

use super::{Received, split};
use crate::{Answer, ApiError, AppState, Routes};

const GB: u64 = 1024 * 1024 * 1024;
/// Of the packed image.
const LARGEST: u64 = 5 * GB;
/// Stays free, so that Podnest can always save its own data. `engine` keeps the same.
const RESERVED: u64 = 2 * GB;
/// Between two pieces of the image.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// How often an upload is looked at while it runs, in bytes and in time.
const LOOK_EVERY: (u64, Duration) = (64 * 1024 * 1024, Duration::from_secs(10));
/// Shorter values, such as `true`, would make a log unreadable without hiding anything.
const SHORTEST_HIDDEN: usize = 8;

pub fn routes(routes: Routes) -> Routes {
    routes.read(routes!(started)).read(routes!(failed)).read(routes!(delivered))
}

fn refused() -> Error {
    Error::invalid(
        "token",
        "This is not a token of the workflow that builds this deploy. Its file must be on the \
         app's branch, and exactly as Podnest shows it.",
    )
}

fn over() -> Error {
    Error::conflict("This deploy does not wait for GitHub any more.")
}

/// A deploy that waits for GitHub, and the workflow that builds it.
struct Build {
    deploy: deploys::Model,
    found: Found,
    folder: Folder,
    workflow: Workflow,
}

impl Build {
    async fn check(state: &AppState, headers: &HeaderMap, deploy_id: &str) -> Result<Self> {
        let token = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        let token = token.and_then(|value| value.split_once(' ')).ok_or_else(refused)?.1;
        let domain = state.config.dashboard_domain.as_deref().ok_or_else(refused)?;
        let db = state.cx.db.read();
        let deploy = deploys::Entity::find_by_id(deploy_id).one(db).await?.ok_or_else(refused)?;
        let folder = Folder::new(&state.config.data_dir, &deploy);
        // Also before GitHub is asked for its keys, so that nobody can make Podnest ask for nothing.
        if !is_waiting(&folder, &deploy) {
            return Err(over());
        }
        let found = Found::find_active(db, &deploy.service_id).await?;
        let source = SourceSpec::find(db, &deploy.service_id).await?.ok_or_else(refused)?;
        let connection = source.connection_id.as_deref().ok_or_else(refused)?;
        let connection = find_in_team(db, &found.place.project.team_id, connection).await?;
        let host = open::<dyn GitHost>(&state.cx, &connection).await?;
        let audience = address(domain, &deploy.id);
        let workflow = host.check_workflow(&Secret::from(token), &audience).await?;

        let repo = source.repo.unwrap_or_default();
        let branch = format!("refs/heads/{}", deploy.branch.as_deref().ok_or_else(refused)?);
        let file = format!("{}/.github/workflows/{WORKFLOW}@{branch}", workflow.repository);
        let fits = workflow.repository.eq_ignore_ascii_case(&repo)
            && workflow.r#ref == branch
            && workflow.workflow_ref == file
            // Others, such as for a pull request, can run the code of a stranger.
            && workflow.event_name == "workflow_dispatch";
        if !fits {
            return Err(refused());
        }
        Ok(Self { deploy, found, folder, workflow })
    }
}

/// The workflow on GitHub asks what to do. The answer is a script with the env vars of the build
#[utoipa::path(post, path = "/hooks/build/{deploy}/start", operation_id = "github_build_started",
    params(("deploy" = String, Path)),
    responses((status = 200, body = String, content_type = "text/x-shellscript")))]
async fn started(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Result<Response, ApiError> {
    let (headers, actor, _) = split(request);
    let build = Build::check(&state, &headers, &id).await?;
    let env = open_env(&state.cx, &build.deploy)?;
    let script = tokio::fs::read_to_string(build.folder.script()).await.internal()?;
    let env = env.iter().filter(|(_, value)| value.build_time);
    let script = with_env(env.map(|(name, value)| (&**name, &value.value))) + &script;
    // It gives secrets out, so it is written down.
    let tx = state.cx.db.begin_write().await?;
    let target = build.found.place.target("deploy", &build.deploy.id);
    let actor = Actor { id: "github".into(), ..actor };
    record(&tx, &actor, "deploys.github_started", &target, &Change::default()).await?;
    tx.commit().await?;
    let headers =
        [(header::CONTENT_TYPE, "text/x-shellscript"), (header::CACHE_CONTROL, "no-store")];
    Ok((headers, script).into_response())
}

/// The lines that hand the env vars to the script: for BuildKit, for Railpack, and hidden in the
/// log of GitHub.
fn with_env<'a>(env: impl Iterator<Item = (&'a str, &'a Secret)>) -> String {
    let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    let mut text = "secrets=() names=() values=()\n".to_owned();
    for (index, (name, value)) in env.enumerate() {
        let value = value.expose();
        for line in value.lines().map(str::trim).filter(|line| line.len() >= SHORTEST_HIDDEN) {
            let line = line.replace('%', "%25");
            writeln!(text, "printf '%s\\n' {}", quote(&format!("::add-mask::{line}"))).unwrap();
        }
        // Under names of our own, so that a value called PATH cannot change the script itself.
        writeln!(text, "export PODNEST_VALUE_{index}={}", quote(value)).unwrap();
        let secret = quote(&format!("id={name},env=PODNEST_VALUE_{index}"));
        writeln!(text, "secrets+=(--secret {secret})").unwrap();
        // Railpack cannot use these.
        if !name.contains('.') {
            writeln!(text, "names+=({})", quote(&format!("--env={name}"))).unwrap();
            writeln!(text, "values+=(-e {}\"$PODNEST_VALUE_{index}\")", quote(&format!("{name}=")))
                .unwrap();
        }
    }
    text
}

/// The workflow on GitHub could not build the image
#[utoipa::path(post, path = "/hooks/build/{deploy}/failed", operation_id = "github_build_failed",
    params(("deploy" = String, Path)), responses((status = 200, body = Received)))]
async fn failed(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Answer<Received> {
    let (headers, actor, _) = split(request);
    let Build { deploy, folder, workflow, .. } = Build::check(&state, &headers, &id).await?;
    let reason = format!("The build on GitHub failed. Its log says why: {}", workflow.url);
    let actor = Actor { id: "github".into(), ..actor };
    let leave = || std::fs::write(folder.failure(), reason);
    answered(&state.cx, &actor, &folder, &deploy.id, "deploys.github_failed", leave).await?;
    state.engine.wake();
    Ok(Json(Received { accepted: true }))
}

/// The workflow on GitHub sends the finished image, a gzipped tar in the format of `docker save`
#[utoipa::path(post, path = "/hooks/build/{deploy}", operation_id = "github_build",
    params(("deploy" = String, Path)),
    request_body(content = Vec<u8>, content_type = "application/gzip"),
    responses((status = 200, body = Received)))]
async fn delivered(
    State(state): State<AppState>,
    Path(id): Path<String>,
    request: Request,
) -> Answer<Received> {
    let (headers, actor, body) = split(request);
    let Build { deploy, folder, .. } = Build::check(&state, &headers, &id).await?;
    let size =
        headers.get(header::CONTENT_LENGTH).and_then(|size| size.to_str().ok()?.parse().ok());
    let size: u64 = size.ok_or_else(|| Error::invalid("body", "The size is missing."))?;
    if size > LARGEST {
        return Err(Error::invalid("body", "The image is too large. It may have 5 GB.").into());
    }
    // Again and again while it arrives: others need the disk too, and the deploy can end meanwhile.
    let (db, wait_folder, deploy_id) = (state.cx.db.read(), &folder, &deploy.id);
    let look = |left: u64| async move {
        let now = deploys::Entity::find_by_id(deploy_id).one(db).await?;
        if !now.is_some_and(|deploy| is_waiting(wait_folder, &deploy)) {
            return Err(over());
        }
        let disk = rustix::fs::statvfs(wait_folder.path()).internal()?;
        if (disk.f_bavail * disk.f_frsize).saturating_sub(RESERVED) < left {
            return Err(Error::conflict("The server's disk is too full for this image."));
        }
        Ok(())
    };
    look(size).await?;
    // It removes itself if anything goes wrong.
    let part = tempfile::NamedTempFile::new_in(folder.path()).internal()?;
    receive(body, File::from_std(part.reopen().internal()?), size, look).await?;
    let actor = Actor { id: "github".into(), ..actor };
    let leave = || part.persist(folder.image()).map(drop).map_err(|error| error.error);
    answered(&state.cx, &actor, &folder, &deploy.id, "deploys.github_delivered", leave).await?;
    state.engine.wake();
    Ok(Json(Received { accepted: true }))
}

async fn receive<F: Future<Output = Result<()>>>(
    body: Body,
    mut file: File,
    size: u64,
    look: impl Fn(u64) -> F,
) -> Result<()> {
    let cut_off = || Error::invalid("body", "The image did not arrive whole.");
    let (mut body, mut got) = (body.into_data_stream(), 0);
    let mut looked = (0, Instant::now());
    while let Some(piece) = timeout(LONGEST_PAUSE, body.next()).await.map_err(|_| cut_off())? {
        let piece = piece.map_err(|_| cut_off())?;
        got += piece.len() as u64;
        if got > size {
            break;
        }
        file.write_all(&piece).await.internal()?;
        if got - looked.0 >= LOOK_EVERY.0 || looked.1.elapsed() >= LOOK_EVERY.1 {
            look(size - got).await?;
            looked = (got, Instant::now());
        }
    }
    if got != size {
        return Err(cut_off());
    }
    file.sync_all().await.internal()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn an_upload_ends_with_its_deploy_however_slow_it_is() {
        let drip = futures_util::stream::unfold(0_u64, |sent| async move {
            tokio::time::sleep(Duration::from_secs(50)).await;
            Some((Ok::<_, std::io::Error>("x"), sent + 1))
        });
        let file = File::from_std(tempfile::tempfile().unwrap());
        let end = Instant::now() + Duration::from_secs(600);
        let look = |_| async move { if Instant::now() > end { Err(over()) } else { Ok(()) } };
        let error = receive(Body::from_stream(drip), file, 1000, look).await.unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert!(Instant::now() < end + Duration::from_secs(100));
    }

    #[test]
    fn a_shell_gets_every_value_as_it_is() {
        let odd = "it's $HOME `id` \"x\" \\ 100%\nsecond line\n";
        let env = [("A.B", "plain value"), ("ODD", odd), ("PATH", "/nowhere")];
        let env = env.map(|(name, value)| (name, Secret::from(value)));
        let script = with_env(env.iter().map(|(name, value)| (*name, value)))
            + "printf '%s|' \"${secrets[@]}\" \"${names[@]}\" \"${values[@]}\" \"$PODNEST_VALUE_1\"";
        let out = Command::new("bash").args(["-euc", &script]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let masks = "::add-mask::plain value\n::add-mask::it's $HOME `id` \"x\" \\ 100%25\n\
                     ::add-mask::second line\n::add-mask::/nowhere\n";
        let expected = format!(
            "{masks}--secret|id=A.B,env=PODNEST_VALUE_0|--secret|id=ODD,env=PODNEST_VALUE_1|\
             --secret|id=PATH,env=PODNEST_VALUE_2|--env=ODD|--env=PATH|-e|ODD={odd}|\
             -e|PATH=/nowhere|{odd}|"
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
    }
}
