//! Closes the previews of pull requests that ended while no message about it arrived, such as during an
//! update of Podnest. Only a clear answer of the host counts, never a missing one.

use std::{collections::HashSet, time::Duration};

use podnest_actions::{
    Actor,
    areas::{
        connections::is_github_com,
        previews::{ClosePreview, Details, OF_BRANCH, all_details},
        services::{Found, SourceSpec},
    },
    run,
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{connections, previews},
    kinds::SourceKind,
    queue::{self, Job, JobKind, NewJob},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::git::PullState;
use serde_json::json;
use tokio::time::timeout;

use crate::{
    Engine,
    git::host,
    work::{Every, Handler},
};

const HANDLER: &str = "previews.pulls";

/// For all questions about one app. A slow host must not hold up the checks of others.
const AT_MOST: Duration = Duration::from_secs(60);

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, _| Box::pin(async move { look(&engine, &job).await }),
    }
}

// Also on every start.
inventory::submit! {
    Every {
        name: HANDLER,
        seconds: 60 * 60,
        run: |engine| Box::pin(async move { look_at_all(&engine).await }),
    }
}

/// The open previews of pull requests, of one app or of all.
async fn open_ones(engine: &Engine, service_id: Option<&str>) -> Result<Vec<previews::Model>> {
    let mut rows = previews::Entity::find()
        .filter(previews::Column::ClosedAt.is_null())
        .filter(previews::Column::PullRequest.ne(OF_BRANCH))
        .order_by_asc(previews::Column::Id);
    if let Some(id) = service_id {
        rows = rows.filter(previews::Column::ServiceId.eq(id));
    }
    Ok(rows.all(engine.cx.db.read()).await?)
}

async fn look_at_all(engine: &Engine) -> Result<()> {
    let mut apps: Vec<_> =
        open_ones(engine, None).await?.into_iter().map(|row| row.service_id).collect();
    apps.sort();
    apps.dedup();
    let mut teams = HashSet::new();
    for service_id in apps {
        let Ok(found) = Found::find_active(engine.cx.db.read(), &service_id).await else {
            continue;
        };
        // One after another, or a team with many apps at a slow host takes the places of all others.
        let group = format!("{HANDLER}:{}", found.place.project.team_id);
        let tx = engine.cx.db.begin_write().await?;
        if teams.insert(group.clone()) {
            queue::cancel_waiting(&tx, &group).await?;
        }
        let job = NewJob {
            kind: JobKind::Check,
            payload: json!({ "handler": HANDLER, "service_id": service_id }),
            server_id: found.service.server_id,
            group_key: Some(group),
            run_at_ms: engine.cx.clock.now_ms(),
        };
        queue::enqueue(&tx, job).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn look(engine: &Engine, job: &Job) -> Result<()> {
    let id = job.payload["service_id"].as_str().ok_or_else(|| Error::not_found("service"))?;
    if timeout(AT_MOST, look_at(engine, id)).await.is_err() {
        tracing::warn!("the Git host of {id} is slow, so its other pull requests are asked later");
    }
    Ok(())
}

async fn look_at(engine: &Engine, service_id: &str) {
    let ask = async {
        let db = engine.cx.db.read();
        let rows = open_ones(engine, Some(service_id)).await?;
        let mut details = all_details(db, rows.iter().map(|row| &*row.id)).await?;
        for row in rows {
            let Some(details) = details.remove(&row.id) else { continue };
            // Nobody knows where the pull request of an image is.
            if details.tag.is_some() {
                continue;
            }
            match state(engine, &row, &details).await {
                Ok(Some(state)) if !state.open => close(engine, &row, state).await?,
                // It says nothing about the others, such as when a repository was replaced.
                Ok(_) | Err(Error::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    };
    // An unreachable host, or one that refuses, says nothing about what is closed.
    if let Err(error) = ask.await {
        tracing::warn!("could not ask for the pull requests of {service_id}: {error}");
    }
}

/// What the host says about a pull request. `None` if nothing is certain.
async fn state(
    engine: &Engine,
    row: &previews::Model,
    details: &Details,
) -> Result<Option<PullState>> {
    let db = engine.cx.db.read();
    let Ok(copy) = Found::find_active(db, &details.copy_id).await else { return Ok(None) };
    // The app itself may have moved to another repository, which has other pull requests.
    let Some(source) = SourceSpec::find(db, &details.copy_id).await? else { return Ok(None) };
    let Some(repo) = source.repo else { return Ok(None) };
    let team_id = &copy.place.project.team_id;
    let number = u64::try_from(row.pull_request).internal()?;
    if let Some(connection) = &source.connection_id {
        return host(engine, team_id, connection).await?.pull_request(&repo, number).await;
    }
    if source.kind != SourceKind::Github {
        return Ok(None);
    }
    // A public repository. The message came through one of the team's connections.
    let all = connections::Entity::find()
        .filter(connections::Column::TeamId.eq(team_id))
        .filter(connections::Column::Provider.eq("github"));
    let mut answer = Ok(None);
    for connection in all.all(db).await? {
        if !is_github_com(&engine.cx.secrets, &connection) {
            continue;
        }
        answer = match host(engine, team_id, &connection.id).await {
            Ok(host) => host.pull_request(&repo, number).await,
            Err(error) => Err(error),
        };
        if matches!(answer, Ok(Some(_))) {
            break;
        }
    }
    answer
}

async fn close(engine: &Engine, row: &previews::Model, state: PullState) -> Result<()> {
    // With the host's time, a message that it is open again wins, also if it came meanwhile.
    let close = ClosePreview { id: row.id.clone(), changed_at: Some(state.changed_at) };
    match run(&engine.cx, &Actor::system("previews"), close).await {
        Err(Error::Conflict { .. } | Error::NotFound { .. }) => Ok(()),
        done => done.map(drop),
    }
}
