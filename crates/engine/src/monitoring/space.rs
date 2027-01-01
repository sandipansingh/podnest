//! What apps take on the disk. Only those that a person asked for, see `areas::disk`.
//!
//! Counting files is hard work for a disk that all teams share. So one app after the other is
//! counted on a server, each only now and then, and no team can keep another one waiting for long.

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use podnest_actions::{
    Actor, Cx,
    areas::{
        deploys::{StopApp, is_stopped},
        disk::{self, MB, Measured, Watched},
        moves::is_moving,
        services::Found,
        spread, volumes,
    },
    run,
};
use podnest_core::{Error, Result};
use podnest_db::{entities::servers, kinds::VolumeKind, sea_orm::EntityTrait};
use podnest_integrations::notifications::Level;
use tokio::time::timeout;

use super::{
    Watch,
    servers::answers,
    trouble::{self, Known, Subject, notice},
};
use crate::host::SpaceOf;

/// How long after a count the next one starts, at the earliest.
const BETWEEN_MS: i64 = 10 * 60 * 1000;
/// An app whose count takes long is counted less often: at most a twentieth of the time.
const TIMES_AS_LONG: i64 = 20;
/// Then the apps of a server are sorted again, so that those of other teams get their turn.
const ROUND: Duration = Duration::from_secs(5 * 60);
/// More than a count may take on one server.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Somebody who starts a stopped app again has this long to make room.
const RUNS_ON_MS: i64 = 60 * 60 * 1000;

/// In hundredths of the size that a person chose. The lower ones keep an app that stays around a
/// size from sending message after message.
const ALMOST: u64 = 80;
const ROOM: u64 = 75;
const BELOW: u64 = 95;

struct Due {
    service_id: String,
    watched: Watched,
    last: Measured,
    found: Found,
}

pub async fn check(watch: &Watch<'_>, cx: &Cx) -> Result<()> {
    let all = disk::all(watch.db.read()).await?;
    let almost = Known::load(watch, "app.disk_almost").await?;
    let reached = Known::load(watch, "app.disk_reached").await?;
    for known in [&almost, &reached] {
        known
            .forget(watch, |alert| {
                !all.iter().any(|(id, watched, _)| {
                    alert.service_id.as_ref() == Some(id) && watched.alert_mb.is_some()
                })
            })
            .await?;
    }
    if all.is_empty() {
        return Ok(());
    }

    let mut by_server: BTreeMap<String, Vec<Due>> = BTreeMap::new();
    for (service_id, watched, changed_at) in all {
        let last = disk::measured(watch.db.read(), &service_id).await?.unwrap_or_default();
        if !is_due(&last, changed_at, watch.clock.now_ms()) {
            continue;
        }
        let found = match Found::find_active(watch.db.read(), &service_id).await {
            Ok(found) => found,
            // It is in the bin.
            Err(Error::NotFound { .. }) => {
                for known in [&almost, &reached] {
                    known
                        .forget(watch, |alert| alert.service_id.as_ref() == Some(&service_id))
                        .await?;
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        let server = found.service.server_id.clone();
        by_server.entry(server).or_default().push(Due { service_id, watched, last, found });
    }
    let servers = servers::Entity::find().all(watch.db.read()).await?;
    let on_server = by_server
        .into_iter()
        .filter(|(id, _)| servers.iter().any(|server| server.id == *id && answers(server)))
        .map(|(_, due)| one_after_the_other(watch, cx, in_turn(due), &almost, &reached));
    futures_util::future::join_all(on_server).await;
    Ok(())
}

fn is_due(last: &Measured, changed_at: i64, now: i64) -> bool {
    let since = now - last.tried_at;
    // Somebody who changed something wants to see it soon, but must not keep the disk busy.
    let soon = changed_at >= last.tried_at || since >= BETWEEN_MS;
    // Below zero, the clock of the server was set back.
    since < 0 || soon && since >= last.took_ms.saturating_mul(TIMES_AS_LONG)
}

/// The one that waits longest for each team, then the second one of each team, and so on.
fn in_turn(mut due: Vec<Due>) -> Vec<Due> {
    due.sort_by_key(|one| one.last.tried_at);
    let mut before: HashMap<String, usize> = HashMap::new();
    let mut ranked: Vec<(usize, Due)> = Vec::new();
    for one in due {
        let count = before.entry(one.found.place.project.team_id.clone()).or_default();
        ranked.push((*count, one));
        *count += 1;
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, one)| one).collect()
}

async fn one_after_the_other(
    watch: &Watch<'_>,
    cx: &Cx,
    due: Vec<Due>,
    almost: &Known,
    reached: &Known,
) {
    let start = tokio::time::Instant::now();
    for one in due {
        if start.elapsed() > ROUND {
            return;
        }
        // One app that cannot be measured must not hide the others.
        if let Err(error) = look_at(watch, cx, &one, almost, reached).await {
            tracing::warn!("the disk space of {}: {error}", one.service_id);
        }
    }
}

async fn look_at(
    watch: &Watch<'_>,
    cx: &Cx,
    due: &Due,
    almost: &Known,
    reached: &Known,
) -> Result<()> {
    let db = watch.db.read();
    // Its files are in two places now.
    if is_moving(db, &due.service_id).await? {
        return Ok(());
    }
    let tried_at = watch.clock.now_ms();
    let result = measure(watch, due).await;
    let now = watch.clock.now_ms();
    let mut last =
        Measured { tried_at, took_ms: now - tried_at, problem: None, ..due.last.clone() };
    match result {
        Ok((container_bytes, volumes)) => {
            last = Measured { at: Some(tried_at), container_bytes, volumes, ..last };
        }
        Err(error) => {
            tracing::warn!("the disk space of {} is not known: {error}", due.service_id);
            last.problem = Some(error.public_message());
        }
    }
    // A person may have changed their mind while it was counted.
    let same = disk::of(db, &due.service_id).await? == Some(due.watched);
    if !same {
        let pace = Measured { tried_at, took_ms: now - tried_at, ..due.last.clone() };
        return save(watch, &due.service_id, &pace).await;
    }
    if last.stopped && !is_stopped(db, &due.service_id).await? {
        last.stopped = false;
        last.runs_until = Some(now + RUNS_ON_MS);
    }
    // An old number is no reason to do anything.
    if last.problem.is_none()
        && let Some(size) = due.watched.alert_mb
    {
        act(watch, cx, due, size as u64 * MB, &mut last, almost, reached).await?;
    }
    save(watch, &due.service_id, &last).await
}

async fn save(watch: &Watch<'_>, service_id: &str, last: &Measured) -> Result<()> {
    let tx = watch.db.begin_write().await?;
    if disk::of(&*tx, service_id).await?.is_some() {
        disk::save_measured(&tx, service_id, last).await?;
    } else {
        // Nobody wants the numbers any more.
        disk::save_measured(&tx, service_id, &last.only_pace()).await?;
    }
    tx.commit().await
}

/// On all servers together.
async fn measure(watch: &Watch<'_>, due: &Due) -> Result<(u64, BTreeMap<String, u64>)> {
    let db = watch.db.read();
    let service = &due.found.service;
    let rows = volumes::of(db, &service.id).await?;
    // The other kinds belong to a database or to the server.
    let own = rows.into_iter().filter(|row| row.kind == VolumeKind::Volume);
    let names: Vec<String> = own.map(|row| row.id).collect();
    let of = SpaceOf {
        service_id: &service.id,
        environment_id: &service.environment_id,
        volumes: &names,
    };
    let copies = spread::copies_of(db, &service.id).await?;
    let (mut written, mut volumes) = (0_u64, BTreeMap::new());
    for server in [&service.server_id].into_iter().chain(&copies) {
        let ask = async { watch.hosts.host(server).await?.space(of).await };
        let used = timeout(TIMEOUT, ask).await;
        let used = used.map_err(|_| Error::conflict("The server did not answer in time."))??;
        written = written.saturating_add(used.container_bytes);
        for (name, bytes) in used.volumes {
            let sum: &mut u64 = volumes.entry(name).or_default();
            *sum = sum.saturating_add(bytes);
        }
    }
    Ok((written, volumes))
}

async fn act(
    watch: &Watch<'_>,
    cx: &Cx,
    due: &Due,
    size: u64,
    last: &mut Measured,
    almost: &Known,
    reached: &Known,
) -> Result<()> {
    let (name, team) = (&due.found.service.name, &due.found.place.project.team_id);
    let subject = || Subject::Service(due.service_id.clone());
    let used = last.total();
    let percent = (u128::from(used) * 100 / u128::from(size)) as u64;
    let uses = format!("It uses {} and you chose {}.", in_words(used), in_words(size));
    let tell =
        |event: &str, level, title: String, text: String| notice(watch, event, level, title, text);
    if used < size {
        last.runs_until = None;
        if percent < BELOW && reached.has(&subject()) {
            let title = format!("{name} is below its disk space again");
            let ok = tell("app.disk_ok", Level::Success, title, uses);
            reached.close(watch, &subject(), ok).await?;
            if percent < ROOM {
                almost.forget(watch, |alert| subject().is(alert)).await?;
            }
        } else if percent >= ALMOST && !reached.has(&subject()) {
            let title = format!("{name} uses {percent}% of its disk space");
            let then = if due.watched.stop_app {
                " Podnest stops the app when it reaches that."
            } else {
                " Nothing stops the app from using more."
            };
            let warning = tell("app.disk_almost", Level::Warning, title, uses + then);
            almost.open(watch, team, subject(), warning).await?;
        } else if percent < ROOM {
            let title = format!("{name} has room on the disk again");
            let ok = tell("app.disk_ok", Level::Success, title, uses);
            almost.close(watch, &subject(), ok).await?;
        }
        return Ok(());
    }

    let now = watch.clock.now_ms();
    let runs = due.found.service.live_deploy_id.is_some()
        && !is_stopped(watch.db.read(), &due.service_id).await?;
    let may_run = last.runs_until.is_some_and(|until| now < until);
    if due.watched.stop_app && runs && !may_run {
        let stop = StopApp { id: due.service_id.clone() };
        match run(cx, &Actor::system("disk space"), stop).await {
            Ok(_) => {
                last.stopped = true;
                last.runs_until = None;
                // First what must not be forgotten, or it would be stopped again too soon.
                save(watch, &due.service_id, last).await?;
                let title = format!("{name} was stopped, because it uses too much disk space");
                let text = format!(
                    "{uses} No data was deleted. If you start it again, it runs for an hour at \
                     least, so that you can make room."
                );
                let stopped = tell("app.disk_stopped", Level::Error, title, text);
                if reached.has(&subject()) {
                    let tx = watch.db.begin_write().await?;
                    let about = (Some(due.service_id.as_str()), None);
                    let dashboard = watch.dashboard();
                    trouble::tell(&tx, watch.clock, dashboard, team, about, &stopped).await?;
                    return tx.commit().await;
                }
                return reached.open(watch, team, subject(), stopped).await;
            }
            // Such as while its database goes back to a backup. The next look tries again.
            Err(error) => tracing::warn!("{} could not be stopped: {error}", due.service_id),
        }
    }
    let title = format!("{name} reached its disk space");
    let then = match (due.watched.stop_app, runs) {
        (true, true) => "Podnest could not stop it yet and tries again.",
        (_, true) => "It goes on running and can use more.",
        (_, false) => "It does not run.",
    };
    let text = format!("{uses} {then}");
    let warning = tell("app.disk_reached", Level::Error, title, text);
    reached.open(watch, team, subject(), warning).await
}

fn in_words(bytes: u64) -> String {
    let mb = bytes as f64 / MB as f64;
    if mb < 1024.0 { format!("{mb:.0} MB") } else { format!("{:.1} GB", mb / 1024.0) }
}
