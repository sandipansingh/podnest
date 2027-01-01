//! Looks for newer versions of the images that apps run, tells the team, and updates apps by
//! themselves at the hour that a person chose. An update is an ordinary deploy, so the old version
//! stays live if the new one does not pass its check.
//!
//! Only services where a person switched it on are looked at. Everything is kept in the database.

pub mod digest;

use std::{collections::HashMap, time::Duration};

use futures_util::{StreamExt, stream};
use podnest_actions::{
    Actor, Outcome,
    areas::{
        deploys::{CreateDeploy, RUNNING},
        image_updates::{
            self as saved, HOUR_MS, Known, Mode, Seen, State, Updating, Wanted, held_back, state,
        },
        moves::is_moving,
        notifications,
        services::{Found, SourceSpec},
        templates::{self as one_click, TemplateSettings, template_id},
    },
    run,
};
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, environments, projects, services, templates},
    kinds::{DeployState, DeployTrigger, ServiceKind},
    sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, JoinType, QueryFilter, QuerySelect},
};
use podnest_integrations::notifications::{Fact, Level, Notice};
use tokio::time::timeout;

use crate::{Engine, deploy::source, work::Every};

inventory::submit! {
    Every {
        name: "image_updates",
        seconds: 60,
        run: |engine| Box::pin(async move { look(&engine).await }),
    }
}

/// How often a registry is asked for one app.
const EVERY_MS: i64 = 6 * HOUR_MS;
/// Up to this much is added, so that apps do not all ask at once.
const SPREAD_MS: i64 = HOUR_MS / 2;
/// An update that is later than this waits for the next day, such as after the server was off.
const LATE_MS: i64 = HOUR_MS;
/// For signing in and asking.
const PATIENCE: Duration = Duration::from_secs(20);
/// How many teams get a turn each minute, and with how many apps. The others are next.
const TEAMS_AT_A_TIME: usize = 20;
const MOST_OF_A_TEAM: usize = 3;
/// Teams, not apps: a registry that does not answer holds up only the team that uses it.
const SIDE_BY_SIDE: usize = 4;

/// Looks at every service that is due.
pub async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let all = saved::all(db).await?;
    if all.is_empty() {
        return Ok(());
    }
    let ids: Vec<_> = all.iter().map(|(id, _)| id.clone()).collect();
    let (mut rows, mut teams) = (HashMap::new(), HashMap::new());
    // Databases allow only so many values in one question.
    for ids in ids.chunks(500) {
        let found =
            services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
        rows.extend(found.into_iter().map(|row| (row.id.clone(), row)));
        teams.extend(teams_of(db, ids).await?);
    }
    let now = engine.cx.clock.now_ms();
    let mut due = Vec::new();
    for (id, wanted) in all {
        let Some(row) = rows.get(&id) else {
            let tx = engine.cx.db.begin_write().await?;
            saved::forget(&tx, &id).await?;
            tx.commit().await?;
            continue;
        };
        let Some(team) = teams.remove(&id).filter(|_| row.deleted_at.is_none()) else { continue };
        let mut seen = saved::seen(db, &id).await?;
        // Those that only wait for their deploy take no turn from others.
        if let Some(updating) = seen.updating.take() {
            match ended(engine, &id, &updating).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    tracing::error!("the update of the image of {id}: {error}");
                    continue;
                }
            }
        }
        // An update whose hour has come goes before those that only look.
        let turn = match seen.update_at {
            Some(at) if at <= now => (false, at),
            _ if seen.look_at <= now || seen.live != row.live_deploy_id => (true, seen.look_at),
            _ => continue,
        };
        due.push(Due { team, turn, app: (id, wanted) });
    }
    stream::iter(turns(due))
        .for_each_concurrent(SIDE_BY_SIDE, |apps| async move {
            for (id, wanted) in apps {
                if let Err(error) = one(engine, &id, &wanted).await {
                    tracing::error!("newer versions of the image of {id}: {error}");
                    if let Err(error) = put_off(engine, &id, &wanted).await {
                        tracing::error!("newer versions of the image of {id}: {error}");
                    }
                }
            }
        })
        .await;
    Ok(())
}

struct Due<T> {
    team: String,
    /// Whether it only looks, and since when it is due.
    turn: (bool, i64),
    app: T,
}

/// The apps that have their turn now, by team. The team that waits longest comes first.
fn turns<T>(mut due: Vec<Due<T>>) -> Vec<Vec<T>> {
    due.sort_by_key(|due| due.turn);
    let mut teams: Vec<(String, Vec<T>)> = Vec::new();
    for Due { team, app, .. } in due {
        match teams.iter().position(|(id, _)| *id == team) {
            Some(at) if teams[at].1.len() < MOST_OF_A_TEAM => teams[at].1.push(app),
            None if teams.len() < TEAMS_AT_A_TIME => teams.push((team, vec![app])),
            _ => {}
        }
    }
    teams.into_iter().map(|(_, apps)| apps).collect()
}

/// The team of each of these services, by the service's ID.
async fn teams_of(db: &DatabaseConnection, ids: &[String]) -> Result<Vec<(String, String)>> {
    let environment = services::Entity::belongs_to(environments::Entity)
        .from(services::Column::EnvironmentId)
        .to(environments::Column::Id)
        .into();
    let project = environments::Entity::belongs_to(projects::Entity)
        .from(environments::Column::ProjectId)
        .to(projects::Column::Id)
        .into();
    let teams = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .column(projects::Column::TeamId)
        .join(JoinType::InnerJoin, environment)
        .join(JoinType::InnerJoin, project)
        .filter(services::Column::Id.is_in(ids))
        .into_tuple()
        .all(db)
        .await?;
    Ok(teams)
}

/// After a mistake, so that the same app does not come first again every minute.
async fn put_off(engine: &Engine, id: &str, wanted: &Wanted) -> Result<()> {
    let now = engine.cx.clock.now_ms();
    let next = wanted.next(now)?;
    let service = services::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
    let tx = engine.cx.db.begin_write().await?;
    saved::save_seen(&tx, id, |seen| {
        seen.look_at = now + HOUR_MS;
        seen.live = service.and_then(|service| service.live_deploy_id);
        if seen.update_at.is_some_and(|at| at <= now) {
            seen.update_at = next;
        }
    })
    .await?;
    tx.commit().await
}

async fn one(engine: &Engine, id: &str, wanted: &Wanted) -> Result<()> {
    let db = engine.cx.db.read();
    let found = Found::find_active(db, id).await?;
    let before = saved::seen(db, id).await?;
    let now = engine.cx.clock.now_ms();
    let update_at = before.update_at.filter(|at| *at <= now);
    let answer = version_now(engine, &found).await;
    let next = wanted.next(now)?;

    let tx = engine.cx.db.begin_write().await?;
    let mut is_mine = false;
    saved::save_seen(&tx, id, |seen| {
        // Unless a person changed the hour while the registry was asked.
        is_mine = update_at.is_some() && seen.update_at == update_at;
        let spread = id.bytes().fold(0, |sum: i64, byte| (sum * 31 + i64::from(byte)) % SPREAD_MS);
        seen.look_at = now + EVERY_MS + spread;
        seen.live = found.service.live_deploy_id.clone();
        if is_mine {
            // Before the deploy starts, so that a mistake cannot start one every minute.
            seen.update_at = next;
        }
        match answer {
            Ok((image, newest)) => learn(seen, &found, now, image, newest),
            Err(error) => seen.problem = Some(error.public_message()),
        }
    })
    .await?;
    let seen = saved::seen(&*tx, id).await?;
    let newer = seen.problem.is_none() && state(&found.service, &seen) == State::Newer;
    if wanted.mode == Mode::Tell && newer && seen.told != seen.newest {
        saved::save_seen(&tx, id, |seen| seen.told.clone_from(&seen.newest)).await?;
        tell(engine, &tx, &found, &seen.image).await?;
    }
    tx.commit().await?;
    match update_at {
        Some(at) if is_mine && now <= at + LATE_MS => update(engine, &found, &seen).await,
        _ => Ok(()),
    }
}

fn learn(seen: &mut Seen, found: &Found, now: i64, image: String, newest: String) {
    seen.problem = None;
    seen.looked_at = Some(now);
    let live = found.service.live_deploy_id.as_ref().filter(|live| seen.of(live).is_none());
    if let (Some(live), ServiceKind::App) = (live, found.service.kind) {
        // Nobody asked when it was deployed. Whatever comes from now on is newer.
        seen.learn(Known {
            deploy_id: live.clone(),
            image: image.clone(),
            digest: newest.clone(),
            sure: false,
        });
    }
    (seen.image, seen.newest) = (image, Some(newest));
}

/// The name of what a service runs, and the newest version of it.
async fn version_now(engine: &Engine, found: &Found) -> Result<(String, String)> {
    let db = engine.cx.db.read();
    if let Some(why) = saved::why_not(db, found).await? {
        return Err(Error::conflict(why));
    }
    if found.service.kind == ServiceKind::Template {
        let slug = TemplateSettings::of(&found.service)?.template;
        if one_click::is_own(&slug) {
            // Only of the team it is in now, as for an update.
            let own = match one_click::find(db, &slug).await {
                Ok(own) if own.team_id == found.place.project.team_id => own.summary,
                Ok(_) | Err(Error::NotFound { .. }) => {
                    let message = "Its template was deleted, so there are no updates.";
                    return Err(Error::conflict(message));
                }
                Err(error) => return Err(error),
            };
            return Ok((own.name, own.version.to_string()));
        }
        let row = templates::Entity::find_by_id(template_id(&slug)).one(db).await?;
        let row = row.ok_or_else(|| Error::conflict("Podnest's list has this service no more."))?;
        return Ok((row.name, row.version));
    }
    let source = SourceSpec::find(db, &found.service.id).await?;
    let source = source.ok_or_else(|| Error::not_found("source"))?;
    let digest = ask(engine, found, &source).await?;
    Ok((source.repo.unwrap_or_default(), digest))
}

/// Asks the registry of an app, with the login that a deploy would use.
async fn ask(engine: &Engine, found: &Found, source: &SourceSpec) -> Result<String> {
    let image = source.repo.as_deref().unwrap_or_default();
    let asked = async {
        let login = match &source.connection_id {
            Some(id) => {
                let ids = std::slice::from_ref(id);
                let login = source::login_among(engine, found, ids, image).await?;
                let other = || Error::conflict("The connection is for another registry.");
                Some(login.ok_or_else(other)?)
            }
            None => None,
        };
        digest::newest(image, source::reach(engine, found).await?, login.as_ref()).await
    };
    timeout(PATIENCE, asked).await.unwrap_or_else(|_| {
        Err(Error::conflict(format!("The registry of {image} does not answer in time.")))
    })
}

/// Remembers which version a deploy is about to download. Call it right before the download: if a
/// newer one comes in between, the app is updated once too often, but never too rarely.
///
/// The deploy goes on whatever happens here.
pub async fn remember(engine: &Engine, found: &Found, source: &SourceSpec, deploy_id: &str) {
    let result = async {
        let id = &found.service.id;
        let off = saved::wanted(engine.cx.db.read(), id).await?.mode == Mode::Off;
        if off || saved::why_not(engine.cx.db.read(), found).await?.is_some() {
            return Ok(());
        }
        let digest = ask(engine, found, source).await?;
        let tx = engine.cx.db.begin_write().await?;
        let image = source.repo.clone().unwrap_or_default();
        let known = Known { deploy_id: deploy_id.to_owned(), image, digest, sure: true };
        saved::save_seen(&tx, id, |seen| seen.learn(known)).await?;
        tx.commit().await
    };
    if let Err(error) = result.await {
        tracing::info!("the version of the image of {deploy_id} is not known: {error}");
    }
}

/// The same for a deploy that runs the image of an older one.
pub async fn remember_same(engine: &Engine, service_id: &str, older: &str, deploy_id: &str) {
    let result = async {
        let tx = engine.cx.db.begin_write().await?;
        saved::save_seen(&tx, service_id, |seen| {
            if let Some(known) = seen.of(older).cloned() {
                seen.learn(Known { deploy_id: deploy_id.to_owned(), ..known });
            }
        })
        .await?;
        tx.commit().await
    };
    if let Err(error) = result.await {
        tracing::info!("the version of the image of {deploy_id} is not known: {error}");
    }
}

/// Deploys the newest version, unless something speaks against it.
async fn update(engine: &Engine, found: &Found, seen: &Seen) -> Result<()> {
    let (db, id) = (engine.cx.db.read(), &found.service.id);
    let Some(newest) = seen.newest.clone().filter(|_| seen.problem.is_none()) else {
        return Ok(());
    };
    let runs = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(id))
        .filter(deploys::Column::State.is_in(RUNNING))
        .one(db)
        .await?;
    let needed = matches!(state(&found.service, seen), State::Newer | State::NothingNewer);
    if !needed
        || seen.tried.as_ref() == Some(&newest)
        || runs.is_some()
        || held_back(db, &found.service, seen).await?.is_some()
        || is_moving(db, id).await?
    {
        return Ok(());
    }
    let mut action = CreateDeploy::new(id, None);
    action.trigger = DeployTrigger::Schedule;
    action.commit_message = Some(format!("Newest version of {}", seen.image));
    let Outcome::Done { value, .. } =
        run(&engine.cx, &Actor::system("image_updates"), action).await?
    else {
        return Ok(());
    };
    let tx = engine.cx.db.begin_write().await?;
    let image = seen.image.clone();
    saved::save_seen(&tx, id, |seen| {
        seen.tried = Some(newest.clone());
        seen.updating = Some(Updating { deploy_id: value.id.clone(), image: image.clone() });
        // The deploy may have been quicker, and then it asked by itself.
        if seen.of(&value.id).is_none() {
            seen.learn(Known { deploy_id: value.id, image, digest: newest, sure: true });
        }
    })
    .await?;
    tx.commit().await
}

/// Whether an update by itself is over. Says so to the team if it is live. If it failed, the deploy
/// has said that already.
async fn ended(engine: &Engine, id: &str, updating: &Updating) -> Result<bool> {
    let row = deploys::Entity::find_by_id(&updating.deploy_id).one(engine.cx.db.read()).await?;
    if row.as_ref().is_some_and(|row| RUNNING.contains(&row.state)) {
        return Ok(false);
    }
    let found = Found::find(engine.cx.db.read(), id).await?;
    let live = found.service.live_deploy_id.as_ref() == Some(&updating.deploy_id);
    let tx = engine.cx.db.begin_write().await?;
    saved::save_seen(&tx, &found.service.id, |seen| seen.updating = None).await?;
    if live && row.is_some_and(|row| row.state == DeployState::Ready) {
        let title = format!("{} was updated", found.service.name);
        let text = format!(
            "A newer version of {} passed its check and is live. You can go back to the one before \
             on the app's page.",
            updating.image
        );
        say(engine, &tx, &found, ("deploy.updated", Level::Success, title, text)).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn tell(engine: &Engine, tx: &WriteTx, found: &Found, image: &str) -> Result<()> {
    let title = format!("A newer version for {} is out", found.service.name);
    let text = match found.service.kind {
        ServiceKind::Template
            if one_click::is_own(&TemplateSettings::of(&found.service)?.template) =>
        {
            format!(
                "Your team saved a newer version of {image}. Nothing changes until somebody \
                 starts the update on its page."
            )
        }
        ServiceKind::Template => format!(
            "Podnest has a newer tested version of {image}. Nothing changes until somebody starts \
             the update on its page."
        ),
        _ => format!(
            "The registry has a newer version of {image}. Nothing changes until somebody deploys \
             the app again."
        ),
    };
    say(engine, tx, found, ("deploy.update_ready", Level::Info, title, text)).await
}

async fn say(
    engine: &Engine,
    tx: &WriteTx,
    found: &Found,
    (event, level, title, text): (&str, Level, String, String),
) -> Result<()> {
    let (service, place) = (&found.service, &found.place);
    let fact = |name: &str, value: &str| Fact { name: name.to_owned(), value: value.to_owned() };
    let page = match service.kind {
        ServiceKind::Template => format!("templates/installed/{}", service.id),
        _ => format!("projects/{}/apps/{}/updates", place.project.id, service.id),
    };
    let dashboard = engine.config.dashboard_domain.as_ref();
    let notice = Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts: vec![
            fact("Project", &place.project.name),
            fact("Environment", &place.environment.name),
        ],
        url: dashboard.map(|domain| format!("https://{domain}/{page}")),
        at_ms: engine.cx.clock.now_ms(),
    };
    let team = &place.project.team_id;
    notifications::send_about(tx, &*engine.cx.clock, team, Some(&service.id), &notice).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teams_take_turns() {
        let due = |team: &str, turn, app| Due { team: team.to_owned(), turn, app };
        let mut all: Vec<_> = (0..50).map(|app| due("a", (true, app), app)).collect();
        all.push(due("a", (false, 900), 100));
        all.push(due("b", (false, 800), 200));
        all.push(due("c", (true, 700), 300));
        assert_eq!(turns(all), [vec![200], vec![100, 0, 1], vec![300]]);
        let many = (0..50).map(|team| due(&team.to_string(), (true, 0), team)).collect();
        assert_eq!(turns(many).len(), TEAMS_AT_A_TIME);
    }
}
