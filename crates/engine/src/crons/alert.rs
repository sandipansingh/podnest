//! Tells the team when a scheduled job fails or does not run, once, and when it works again.
//!
//! What a command wrote is never part of a message: it can hold secrets, and messages leave the
//! server. The page of the job shows it.

use podnest_actions::areas::{
    crons::{OPEN, Owner, Schedule},
    notifications,
};
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{alerts, cron_runs, crons, servers},
    kinds::{AlertState, CronReason, CronState, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select,
    },
};
use podnest_integrations::notifications::{Fact, Level, Notice};

use super::Ended;
use crate::Engine;

const FAILED: &str = "cron.failed";
const RECOVERED: &str = "cron.recovered";
/// A job that fails now and then says that it works again at most once in this time. Until then its
/// alert stays open, so it cannot fail anew either.
const CALM_MS: i64 = 60 * 60 * 1000;
/// If a job comes again this soon, nobody needs to hear that it was skipped once.
const SOON_MS: i64 = 60 * 60 * 1000;

/// What there is to say about a job.
pub(super) enum News<'a> {
    Worked,
    /// The reason must be fit for people to read.
    Failed(&'a str),
    /// It did not start. Call this after the skipped run was saved.
    Skipped(&'a str),
}

/// Each job has an alert of its own.
fn rule(cron_id: &str) -> String {
    format!("{FAILED}:{cron_id}")
}

/// Call this in the transaction that ends the run, and only if that really ended it.
pub(super) async fn ended(
    engine: &Engine,
    tx: &WriteTx,
    run: &cron_runs::Model,
    ended: &Ended,
) -> Result<()> {
    let Some(cron) = crons::Entity::find_by_id(&run.cron_id).one(&**tx).await? else {
        return Ok(());
    };
    let why = ended.message.as_deref().unwrap_or_default();
    let news = match ended.state {
        CronState::Done => News::Worked,
        // Somebody who starts a run by hand sees for themselves how it ends.
        _ if run.reason == CronReason::Manual => return Ok(()),
        // Whoever stopped it knows. It did not fail, and nobody knows whether it works.
        CronState::Stopped => return Ok(()),
        CronState::Skipped => News::Skipped(why),
        _ => News::Failed(why),
    };
    match Owner::of(&**tx, &cron).await {
        Err(Error::NotFound { .. }) => Ok(()),
        Err(error) => Err(error),
        Ok(owner) => tell(engine, tx, &cron, &owner, news).await,
    }
}

/// Says it, unless the team knows already.
pub(super) async fn tell(
    engine: &Engine,
    tx: &WriteTx,
    cron: &crons::Model,
    owner: &Owner,
    news: News<'_>,
) -> Result<()> {
    let now = engine.cx.clock.now_ms();
    let (what, why) = match news {
        News::Worked => return worked(engine, tx, cron, owner, now).await,
        // It was switched off while it ran.
        _ if !cron.enabled => return Ok(()),
        News::Skipped(_) if comes_soon(cron, now)? && !skipped_twice(tx, cron).await? => {
            return Ok(());
        }
        News::Failed(why) => ("failed", why),
        News::Skipped(why) => ("did not run", why),
    };
    let known = alerts_of(cron, owner).filter(alerts::Column::State.eq(AlertState::Open));
    if known.count(&**tx).await? > 0 {
        return Ok(());
    }
    alerts::Entity::insert(alerts::ActiveModel {
        id: Set(new_id("alr")),
        team_id: Set(team_of(owner).to_owned()),
        service_id: Set(cron.service_id.clone()),
        server_id: Set(cron.server_id.clone()),
        rule: Set(rule(&cron.id)),
        state: Set(AlertState::Open),
        opened_at: Set(now),
        closed_at: Set(None),
    })
    .exec_without_returning(&**tx)
    .await?;
    let text = format!("{why} You hear again when it works.");
    say(engine, tx, cron, owner, (FAILED, Level::Error, what, text)).await
}

async fn worked(
    engine: &Engine,
    tx: &WriteTx,
    cron: &crons::Model,
    owner: &Owner,
    now: i64,
) -> Result<()> {
    let all = alerts_of(cron, owner);
    let open = all.clone().filter(alerts::Column::State.eq(AlertState::Open)).one(&**tx).await?;
    let Some(open) = open else { return Ok(()) };
    let just_before = all.filter(alerts::Column::ClosedAt.gt(now - CALM_MS));
    if just_before.count(&**tx).await? > 0 {
        return Ok(());
    }
    close(tx, open, now).await?;
    let text = "Its last run ended without an error.".to_owned();
    say(engine, tx, cron, owner, (RECOVERED, Level::Success, "works again", text)).await
}

/// Ends the alerts of jobs that nobody expects to run any more, such as deleted ones and those in
/// the bin. That is no news.
pub(super) async fn forget(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let open = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::Rule.starts_with(rule("")));
    for alert in open.all(db).await? {
        let id = alert.rule.strip_prefix(&rule("")).unwrap_or_default();
        let cron = crons::Entity::find_by_id(id).one(db).await?;
        let owner = match &cron {
            Some(cron) if cron.enabled => match Owner::of(db, cron).await {
                Err(Error::NotFound { .. }) => None,
                owner => Some(owner?),
            },
            _ => None,
        };
        // Its project may have moved to another team.
        if owner.is_some_and(|owner| team_of(&owner) == alert.team_id) {
            continue;
        }
        let tx = engine.cx.db.begin_write().await?;
        close(&tx, alert, engine.cx.clock.now_ms()).await?;
        tx.commit().await?;
    }
    Ok(())
}

async fn close(tx: &WriteTx, alert: alerts::Model, now: i64) -> Result<()> {
    let mut alert = alert.into_active_model();
    alert.state = Set(AlertState::Closed);
    alert.closed_at = Set(Some(now));
    alert.update(&**tx).await?;
    Ok(())
}

fn comes_soon(cron: &crons::Model, now: i64) -> Result<bool> {
    let next = Schedule::parse(&cron.schedule, &cron.time_zone)?.after(now);
    Ok(next.is_some_and(|next| next - now <= SOON_MS))
}

/// Whether the last two times were both skipped. Such a job may never run at all.
async fn skipped_twice(tx: &WriteTx, cron: &crons::Model) -> Result<bool> {
    let last = cron_runs::Entity::find()
        .filter(cron_runs::Column::CronId.eq(&cron.id))
        .filter(cron_runs::Column::Reason.ne(CronReason::Manual))
        .filter(cron_runs::Column::State.is_not_in(OPEN))
        .order_by_desc(cron_runs::Column::Id)
        .limit(2)
        .all(&**tx)
        .await?;
    Ok(last.len() == 2 && last.iter().all(|run| run.state == CronState::Skipped))
}

/// What its team was told. Another team may have had the project before.
fn alerts_of(cron: &crons::Model, owner: &Owner) -> Select<alerts::Entity> {
    alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(rule(&cron.id)))
        .filter(alerts::Column::TeamId.eq(team_of(owner)))
}

fn team_of(owner: &Owner) -> &str {
    match owner {
        Owner::Service(found) => &found.place.project.team_id,
        Owner::Server { instance_team, .. } => instance_team,
    }
}

async fn say(
    engine: &Engine,
    tx: &WriteTx,
    cron: &crons::Model,
    owner: &Owner,
    (event, level, what, text): (&str, Level, &str, String),
) -> Result<()> {
    let (place, facts, page) = match owner {
        Owner::Service(found) => {
            let (service, project) = (&found.service, &found.place.project);
            let fact = |name: &str, value: &str| Fact { name: name.into(), value: value.into() };
            let facts = vec![
                fact("Project", &project.name),
                fact("Environment", &found.place.environment.name),
            ];
            // A database has another page, without its jobs.
            let page = (service.kind != ServiceKind::Database)
                .then(|| format!("projects/{}/apps/{}", project.id, service.id));
            (format!("of {}", service.name), facts, page)
        }
        Owner::Server { id, .. } => {
            let server = servers::Entity::find_by_id(id).one(&**tx).await?;
            let name = server.map_or_else(|| "a server".to_owned(), |server| server.name);
            (format!("on {name}"), Vec::new(), Some(format!("servers/{id}")))
        }
    };
    let clock = &*engine.cx.clock;
    let domain = engine.config.dashboard_domain.as_ref();
    let notice = Notice {
        event: event.to_owned(),
        level,
        title: format!("The job \"{}\" {place} {what}", cron.name),
        text,
        facts,
        url: domain
            .zip(page)
            .map(|(domain, page)| format!("https://{domain}/{page}/scheduled-jobs")),
        at_ms: clock.now_ms(),
    };
    notifications::send_about(tx, clock, team_of(owner), cron.service_id.as_deref(), &notice).await
}
