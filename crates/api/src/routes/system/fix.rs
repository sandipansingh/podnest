//! What Podnest can fix by itself. engine does the work, because `web` has no Docker.

use std::{collections::HashMap, fs, path::Path as FilePath, time::Duration};

use axum::extract::{Path, State};
use podnest_actions::{
    Ref,
    areas::{
        doctor::{Fix, FixProblem},
        system,
    },
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::jobs,
    kinds::JobState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use serde::Deserialize;

use super::doctor::{self, Finding};
use crate::{ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query, later::Id};

/// engine writes every minute. If it stopped, what it wrote says nothing about now.
const OLD: Duration = Duration::from_secs(5 * 60);
/// More than enough to find the last one of each fix.
const LAST_JOBS: u64 = 50;

#[derive(Deserialize)]
struct Written {
    at: i64,
    findings: Vec<Finding>,
}

/// Fix a problem that `GET /system/doctor` found. The finding is `fixing` until it is done
#[utoipa::path(post, path = "/system/doctor/{name}/fix", operation_id = "fix_problem",
    params(("name" = String, Path, description = "The name of the finding")),
    responses((status = 200, body = Changed<Id>)))]
pub async fn fix(
    State(state): State<AppState>,
    caller: Caller,
    Path(name): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    let target = system::target(state.cx.db.read()).await?;
    caller.require("system.update", &target)?;
    let found = doctor::look(&state, &target.team_id).await?;
    let finding = found.into_iter().find(|finding| finding.name == name);
    let finding = finding.ok_or_else(|| Error::not_found("finding"))?;
    if finding.ok {
        return Err(Error::conflict("Nothing is wrong here, so there is nothing to fix.").into());
    }
    if !finding.can_fix {
        let by_hand = finding.fix.unwrap_or_default();
        let message = format!("Podnest cannot fix this by itself. {by_hand}");
        return Err(Error::conflict(message).into());
    }
    caller.change(&state, plan, FixProblem { name }).await
}

/// What engine found last.
pub fn findings(state: &AppState) -> Vec<Finding> {
    let folder = state.config.engine_socket.parent().unwrap_or(FilePath::new(""));
    let written = fs::read(folder.join("doctor.json")).ok();
    let written = written.and_then(|text| serde_json::from_slice::<Written>(&text).ok());
    let oldest = state.cx.clock.now_ms() - OLD.as_millis() as i64;
    written
        .filter(|written| written.at >= oldest)
        .map(|written| written.findings)
        .unwrap_or_default()
}

/// Says for each problem whether Podnest can fix it, and how the last try went.
pub async fn describe(state: &AppState, found: &mut [Finding]) -> Result<()> {
    let engine_works = found.iter().any(|finding| finding.name == "engine" && finding.ok);
    let last = last_tries(state).await?;
    for finding in found.iter_mut().filter(|finding| !finding.ok) {
        let Some(fix) = Fix::find(&finding.name) else { continue };
        // engine knows when its own findings need a person. The others can always be tried.
        let possible = finding.can_fix || fix == Fix::DiskSpace;
        finding.can_fix = possible && engine_works;
        if finding.can_fix {
            finding.fix = Some(fix.says().to_owned());
        }
        match last.get(fix.name()) {
            Some(job) if matches!(job.state, JobState::Waiting | JobState::Running) => {
                finding.fixing = true;
            }
            Some(jobs::Model { state: JobState::Failed, error: Some(error), .. }) => {
                finding.message += &format!(" The last fix did not help: {error}");
            }
            _ => {}
        }
    }
    Ok(())
}

/// The newest job of each fix.
async fn last_tries(state: &AppState) -> Result<HashMap<String, jobs::Model>> {
    let jobs = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(FixProblem::HANDLER))
        .order_by_desc(jobs::Column::Id)
        .limit(LAST_JOBS)
        .all(state.cx.db.read())
        .await?;
    let mut last = HashMap::new();
    for job in jobs {
        if let Some(name) = job.payload.0["name"].as_str().map(str::to_owned) {
            last.entry(name).or_insert(job);
        }
    }
    Ok(last)
}
