//! Restarts apps that run but no longer answer. Only for apps where somebody switched it on.
//! Without any, nothing of this runs.
//!
//! `repair` brings back containers that are missing, and Docker those that crashed. This is for the
//! ones that look fine from outside: the program is there, but it hangs. Any answer counts as life,
//! also an error, because a restart does not repair a database that is away.
//!
//! An app is asked inside its network, so a wrong DNS record or a login gate changes nothing, and
//! it does not count as a visit. A container that does not run, such as that of an app that sleeps,
//! is never touched.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    time::Duration,
};

use futures_util::{
    StreamExt,
    future::{BoxFuture, join_all},
    stream::FuturesUnordered,
};
use podnest_actions::{
    Actor,
    areas::{
        app_sleep::is_asleep,
        backups::is_going_back,
        deploy_times::is_deploying,
        deploys::{is_stopped, switch_group},
        self_heal::{
            HealApp, RESTART, Seen, Silent, all_on, all_seen, forget, is_on, replace_seen,
        },
        services::{AppSettings, Found, Reach},
        site_rules,
    },
    run,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{alerts, deploys, environments, jobs, projects, servers, services},
    kinds::{AlertState, JobState},
    queue::{Job, JobKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::notifications::Level;
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout, timeout_at},
};

use crate::{
    Engine, backups, compose,
    deploy::{
        self,
        check::{GRPC_SCRIPT, ask_beside},
        copies::wanted,
    },
    host::{ContainerState, Host},
    repair::{away, may_build, tell},
    sites::live,
    work::{Every, Handler},
};

/// So many failed looks in a row, a minute apart. An app that may take longer to start gets longer.
const LOOKS: u32 = 3;
/// Looks that are further apart are not in a row, because Podnest was away in between.
const IN_A_ROW_MS: i64 = 5 * 60_000;
/// Looks that are closer together count once, such as right after a restart of Podnest.
const APART_MS: i64 = 45_000;
/// After so many good looks in a row, a restart has helped.
const WELL: u32 = 5;
/// Apps on one server. Each question is a small container of up to 32 MB.
const AT_ONCE: usize = 4;
/// Copies of one app.
const COPIES_AT_ONCE: usize = 2;
/// For all questions to one server in one look. A look waits for all servers, so without a limit a
/// slow one would keep the looks of all others from being in a row. The apps that nobody got to are
/// the first ones next time.
const LOOK_FOR: Duration = Duration::from_secs(90);
/// Longer than the script, because Docker has to start it.
const ASK_TIMEOUT: Duration = Duration::from_secs(30);

/// Podnest restarted it. Closed when it answers.
const RESTARTED: &str = "app.restarted";
/// Restarts did not help.
const UNANSWERED: &str = "app.unresponsive";

inventory::submit! {
    Every { name: "self_heal", seconds: 60, run: |engine| Box::pin(async move { look(&engine).await }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Switch,
        name: RESTART,
        run: |engine, job, _| Box::pin(async move { restart(&engine, &job).await }),
    }
}

/// Asks every app where it is on once, and orders a restart where one is due.
pub async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let on = all_on(db).await?;
    let mut seen = all_seen(db).await?;
    let open: Vec<alerts::Model> = alerts::Entity::find()
        .filter(alerts::Column::Rule.is_in([RESTARTED, UNANSWERED]))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .all(db)
        .await?;
    if on.is_empty() && open.is_empty() {
        return Ok(());
    }
    let ids = on.iter().chain(seen.keys());
    let rows = services::Entity::find().filter(services::Column::Id.is_in(ids)).all(db).await?;
    let known: HashSet<&str> = rows.iter().map(|row| &*row.id).collect();
    // They were deleted for good.
    for id in on.iter().chain(seen.keys()).filter(|id| !known.contains(&***id)) {
        let tx = engine.cx.db.begin_write().await?;
        forget(&tx, id).await?;
        tx.commit().await?;
    }

    // Those that nobody can ask now stay as they are.
    let mut unknown = HashSet::new();
    let mut apps = Vec::new();
    for server in servers::Entity::find().all(db).await? {
        let ours: Vec<&services::Model> =
            rows.iter().filter(|row| on.contains(&row.id) && row.server_id == server.id).collect();
        if ours.is_empty() {
            continue;
        }
        if away(&server) || !may_build(engine, &server.id).await? {
            unknown.extend(ours.iter().map(|row| row.id.clone()));
            continue;
        }
        let mut live = live(engine, &server.id).await?;
        // One that just moved away is asked on its new server.
        live.retain(|(row, _)| on.contains(&row.id) && row.server_id == server.id);
        apps.push((server.id, live));
    }
    let looked = apps.iter().flat_map(|(_, live)| live).map(|(service, _)| service.id.clone());
    let looked: HashSet<String> = looked.collect();
    // One server that answers slowly does not hold up the others.
    let teams = teams(db, &rows).await?;
    engine.memory.asked().retain(|id, _| on.contains(id));
    let until = Instant::now() + LOOK_FOR;
    let looks = apps.into_iter().map(|(server, live)| {
        let apps = live.into_iter().map(|(service, row)| {
            let team = teams.get(&service.environment_id).cloned().unwrap_or_default();
            (team, Asked { before: seen.remove(&service.id), service, row })
        });
        look_on(engine, server, apps.collect(), until)
    });
    join_all(looks).await;

    // Switched off, stopped by a person, or deleted. Nobody has to hear about that.
    for alert in open {
        let id = alert.service_id.as_deref().unwrap_or_default();
        if !looked.contains(id) && !unknown.contains(id) {
            tell::close(engine, alert, None).await?;
        }
    }
    Ok(())
}

/// The team of each environment.
async fn teams(
    db: &impl ConnectionTrait,
    services: &[services::Model],
) -> Result<HashMap<String, String>> {
    let ids = services.iter().map(|service| &service.environment_id);
    let found = environments::Entity::find().filter(environments::Column::Id.is_in(ids));
    let found = found.all(db).await?;
    let ids = found.iter().map(|place| &place.project_id);
    let of = projects::Entity::find().filter(projects::Column::Id.is_in(ids)).all(db).await?;
    let of: HashMap<String, String> = of.into_iter().map(|row| (row.id, row.team_id)).collect();
    let team = |place: environments::Model| Some((place.id, of.get(&place.project_id)?.clone()));
    Ok(found.into_iter().filter_map(team).collect())
}

/// An app to ask, and what was seen of it before.
struct Asked {
    service: services::Model,
    row: deploys::Model,
    before: Option<Seen>,
}

async fn look_on(engine: &Engine, server_id: String, apps: Vec<(String, Asked)>, until: Instant) {
    let host = match timeout_at(until, engine.host(&server_id)).await {
        Ok(Ok(host)) => host,
        Ok(Err(error)) => {
            return tracing::warn!("nobody can ask the apps on {server_id}: {error}");
        }
        Err(_) => return tracing::warn!("nobody can ask the apps on {server_id}: it hangs"),
    };
    let now = engine.cx.clock.now_ms();
    let turns = {
        let asked = engine.memory.asked();
        let turn = |(team, app): (String, Asked)| Turn {
            team,
            counted: app.before.as_ref().map_or(0, |seen| counted(seen, now)),
            last_ms: asked.get(&app.service.id).copied().unwrap_or_default(),
            item: app,
        };
        apps.into_iter().map(turn).collect()
    };
    let host = &*host;
    take_turns(turns, until, |app: Asked| {
        Box::pin(async move {
            let id = app.service.id.clone();
            engine.memory.asked().insert(id.clone(), now);
            if let Err(error) = look_at(engine, host, app, until).await {
                tracing::error!("nobody knows whether {id} answers: {error}");
            }
        })
    })
    .await;
}

/// How often in a row an app did not answer, if one more look may lead to a restart.
fn counted(seen: &Seen, now: i64) -> u32 {
    let goes_on = |silent: &&Silent| !seen.gave_up && now - silent.last_ms <= IN_A_ROW_MS;
    seen.silent.values().filter(goes_on).map(|silent| silent.times).max().unwrap_or_default()
}

struct Turn<T> {
    team: String,
    /// See `counted`.
    counted: u32,
    /// When it was asked last.
    last_ms: i64,
    item: T,
}

/// Works on `AT_ONCE` items at a time, and starts no more after `until`. A free place goes to the
/// team that has the fewest, so many hanging apps of one team do not hold up the others. In a team,
/// those that do not answer already come first, and then those that waited longest.
async fn take_turns<'a, T>(
    mut turns: Vec<Turn<T>>,
    until: Instant,
    work: impl Fn(T) -> BoxFuture<'a, ()>,
) {
    struct Team<T> {
        waiting: VecDeque<T>,
        running: usize,
        started: usize,
        last_ms: i64,
    }
    turns.sort_by_key(|turn| (Reverse(turn.counted), turn.last_ms));
    let mut teams: BTreeMap<String, Team<T>> = BTreeMap::new();
    for turn in turns {
        let team = teams.entry(turn.team).or_insert_with(|| Team {
            waiting: VecDeque::new(),
            running: 0,
            started: 0,
            last_ms: 0,
        });
        team.last_ms = team.last_ms.max(turn.last_ms);
        team.waiting.push_back(turn.item);
    }
    let mut running = FuturesUnordered::new();
    loop {
        while running.len() < AT_ONCE && Instant::now() < until {
            let waiting = teams.iter_mut().filter(|(_, team)| !team.waiting.is_empty());
            let next = waiting.min_by_key(|(_, team)| (team.running, team.started, team.last_ms));
            let Some((name, team)) = next else { break };
            let Some(item) = team.waiting.pop_front() else { break };
            (team.running, team.started) = (team.running + 1, team.started + 1);
            let name = name.clone();
            let work = work(item);
            running.push(async move {
                work.await;
                name
            });
        }
        let Some(name) = running.next().await else { return };
        if let Some(team) = teams.get_mut(&name) {
            team.running -= 1;
        }
    }
}

async fn look_at(engine: &Engine, host: &dyn Host, app: Asked, until: Instant) -> Result<()> {
    let Asked { service, row, before } = &app;
    if Reach::opens_no_port(row) || is_busy(engine, service).await? {
        return Ok(());
    }
    // A new version starts anew.
    let is_new = before.as_ref().is_some_and(|seen| seen.deploy_id != row.id);
    let old = before.clone().filter(|_| !is_new);
    let mut seen = old.unwrap_or_else(|| Seen::new(&row.id));
    if is_new {
        close(engine, service, None).await?;
    }
    let names = wanted(engine, row).await?;
    // Only this waits for the server. The rest must not be cut off in the middle.
    let Ok(answers) = timeout_at(until, ask_all(host, row, &names, COPIES_AT_ONCE)).await else {
        tracing::debug!("{} could not be asked in time", service.id);
        return Ok(());
    };
    let (answers, now) = (answers?, engine.cx.clock.now_ms());
    note(&mut seen, &answers, now);

    if seen.in_a_row > 0 || seen.gave_up {
        let all = answers.iter().all(|(_, _, answer)| *answer == Answer::Answers);
        seen.well = if all { seen.well + 1 } else { 0 };
        if seen.well >= WELL {
            (seen.in_a_row, seen.well, seen.gave_up) = (0, 0, false);
            let title = format!("{} answers again", service.name);
            close(engine, service, Some((title, "It has answered for 5 minutes."))).await?;
        }
    }
    let due = due(&seen, AppSettings::read(&row.settings.0)?.health_timeout_seconds, now);
    let enough = if due.is_empty() { None } else { seen.enough(now) };
    if let Some(why) = &enough {
        // Told before it is saved. A second time says nothing.
        gives_up(engine, service, why).await?;
        seen.gave_up = true;
    }
    if before.as_ref() != Some(&seen) {
        let tx = engine.cx.db.begin_write().await?;
        let saved = replace_seen(&tx, &service.id, before.as_ref(), &seen).await?;
        tx.commit().await?;
        if !saved {
            return Ok(());
        }
    }
    if due.is_empty() || seen.gave_up {
        return Ok(());
    }
    let action =
        HealApp { service_id: service.id.clone(), deploy_id: row.id.clone(), containers: due };
    match run(&engine.cx, &Actor::system("self_heal"), action).await {
        Ok(_) => {
            let title = format!("{} did not answer, so Podnest restarts it", service.name);
            let text = "It runs, but did not answer several times in a row.".to_owned();
            let notice = tell::notice(engine, RESTARTED, Level::Warning, title, text);
            tell::open(engine, service, RESTARTED, &notice).await
        }
        Err(error @ Error::Internal(_)) => Err(error),
        // A person was faster, for example.
        Err(error) => {
            tracing::info!("{} is not restarted: {}", service.id, error.public_message());
            Ok(())
        }
    }
}

/// Whether something else works on the app now, or it is meant not to answer. A build is a reason
/// too: it can take all of the server's time, and the new version may be the repair. One that waits
/// for the end of a quiet time is none.
async fn is_busy(engine: &Engine, service: &services::Model) -> Result<bool> {
    let db = engine.cx.db.read();
    let id = &service.id;
    // A deploy, a backup or a move holds this.
    if compose::try_lock(id).is_none() || site_rules::read(db, id).await?.maintenance {
        return Ok(true);
    }
    let switches = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(switch_group(id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        // The old version sleeps a while after the switch.
        .filter(jobs::Column::RunAt.lte(engine.cx.clock.now_ms()));
    if switches.one(db).await?.is_some() {
        return Ok(true);
    }
    Ok(is_deploying(db, id).await?
        || is_going_back(db, id).await?
        || backups::is_restoring(db, id).await?)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Answers,
    Silent,
    /// It does not run, or Docker cannot tell. That proves nothing about the app.
    Unknown,
}

/// Prints the start of the first answer, whatever its status is. The address is not 127.0.0.1,
/// because visitors do not come from there.
const SCRIPT: &str = r#"
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
[ -n "$ip" ] || exit 1
timeout 10 wget -S -O /dev/null "http://$ip:$1$2" 2>&1 | grep -m 1 -o '^ *HTTP/[0-9.]* [0-9]*'
echo asked
"#;

/// The name of each container, with what `ask` says.
async fn ask_all(
    host: &dyn Host,
    row: &deploys::Model,
    names: &[String],
    at_once: usize,
) -> Result<Vec<(String, String, Answer)>> {
    let places = Semaphore::new(at_once);
    let answers = names.iter().map(async |name| {
        let _place = places.acquire().await;
        ask(host, row, name).await.map(|(container, answer)| (name.clone(), container, answer))
    });
    join_all(answers).await.into_iter().collect()
}

/// Docker's ID of the container, and what it says.
async fn ask(host: &dyn Host, row: &deploys::Model, name: &str) -> Result<(String, Answer)> {
    let settings = AppSettings::read(&row.settings.0)?;
    let runs = async || {
        Ok::<_, Error>(host.state(name).await?.filter(|state| state.running && !state.restarting))
    };
    let Some(before) = runs().await? else { return Ok((String::new(), Answer::Unknown)) };
    let port = deploy::port(row).to_string();
    let command = match settings.grpc {
        true => ["sh", "-c", GRPC_SCRIPT, "sh", &port, "0"],
        false => ["sh", "-c", SCRIPT, "sh", &port, &settings.health_path],
    };
    let command = command.map(str::to_owned);
    let said =
        match timeout(ASK_TIMEOUT, ask_beside(host, name, settings.https_inside, &command)).await {
            Ok(Ok(output)) => String::from_utf8_lossy(&output.out).into_owned(),
            Ok(Err(error)) => {
                tracing::debug!("{name} could not be asked: {error}");
                return Ok((before.id, Answer::Unknown));
            }
            Err(_) => return Ok((before.id, Answer::Unknown)),
        };
    let answer = if said.contains("HTTP/") || said.starts_with("status 200") {
        Answer::Answers
    } else if !said.contains("asked") && !said.starts_with("status") {
        Answer::Unknown
    } else {
        // It may have crashed or been stopped meanwhile.
        let same =
            |after: &ContainerState| after.id == before.id && after.restarts == before.restarts;
        if runs().await?.as_ref().is_some_and(same) { Answer::Silent } else { Answer::Unknown }
    };
    Ok((before.id, answer))
}

fn note(seen: &mut Seen, answers: &[(String, String, Answer)], now: i64) {
    let names: HashSet<&str> = answers.iter().map(|(name, _, _)| &**name).collect();
    seen.silent.retain(|name, _| names.contains(&**name));
    for (name, container, answer) in answers {
        match answer {
            Answer::Answers => {
                seen.silent.remove(name);
                seen.answered.insert(name.clone());
            }
            Answer::Unknown if container.is_empty() => {
                seen.silent.remove(name);
            }
            Answer::Silent if seen.answered.contains(name) => {
                let goes_on = seen.silent.get(name).filter(|silent| {
                    silent.container == *container && now - silent.last_ms <= IN_A_ROW_MS
                });
                let (container, since_ms) = (container.clone(), now);
                let silent = match goes_on {
                    Some(silent) if now - silent.last_ms < APART_MS => continue,
                    Some(silent) => {
                        Silent { last_ms: now, times: silent.times + 1, ..silent.clone() }
                    }
                    None => Silent { container, since_ms, last_ms: now, times: 1 },
                };
                seen.silent.insert(name.clone(), silent);
            }
            Answer::Unknown | Answer::Silent => {}
        }
    }
}

/// The containers that have not answered for long enough. `start_seconds` is the time that the app
/// may take to start.
fn due(seen: &Seen, start_seconds: u32, now: i64) -> Vec<String> {
    let long = |silent: &Silent| {
        silent.last_ms == now
            && silent.times >= LOOKS
            && now - silent.since_ms >= i64::from(start_seconds) * 1000
    };
    let due: BTreeMap<_, _> = seen.silent.iter().filter(|(_, silent)| long(silent)).collect();
    due.into_keys().cloned().collect()
}

async fn gives_up(engine: &Engine, service: &services::Model, why: &str) -> Result<()> {
    let title = format!("{} does not answer", service.name);
    let text = format!(
        "It runs, but does not answer. Podnest does not restart it again, because {why}. Look at \
         its log, or deploy a repaired version."
    );
    let notice = tell::notice(engine, UNANSWERED, Level::Error, title, text);
    tell::open(engine, service, UNANSWERED, &notice).await?;
    close_rules(engine, service, &[RESTARTED], None).await
}

async fn close(
    engine: &Engine,
    service: &services::Model,
    news: Option<(String, &str)>,
) -> Result<()> {
    close_rules(engine, service, &[RESTARTED, UNANSWERED], news).await
}

async fn close_rules(
    engine: &Engine,
    service: &services::Model,
    rules: &[&str],
    news: Option<(String, &str)>,
) -> Result<()> {
    let open = alerts::Entity::find()
        .filter(alerts::Column::Rule.is_in(rules.iter().copied()))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::ServiceId.eq(&service.id))
        .all(engine.cx.db.read())
        .await?;
    // The team hears it once, also if both are open.
    let mut notice = news.map(|(title, text)| {
        tell::notice(engine, "app.recovered", Level::Success, title, text.to_owned())
    });
    for alert in open {
        tell::close(engine, alert, notice.take().as_ref()).await?;
    }
    Ok(())
}

/// The job of `HealApp`. It asks once more, because the app may be well again, and a person may
/// have done something meanwhile.
async fn restart(engine: &Engine, job: &Job) -> Result<()> {
    // Interrupted in the middle. The next looks decide whether it needs another one.
    if job.tries > 1 {
        return Ok(());
    }
    let text = |name: &str| job.payload[name].as_str().ok_or_else(|| Error::not_found(name));
    let (service_id, deploy_id) = (text("service_id")?, text("deploy_id")?);
    let names = job.payload["containers"].as_array().into_iter().flatten();
    let names: Vec<String> = names.filter_map(|name| Some(name.as_str()?.to_owned())).collect();
    // Its files are copied now, for example.
    let Some(_held) = compose::try_lock(service_id) else { return Ok(()) };
    let db = engine.cx.db.read();
    let Some(service) = may_restart(db, service_id, deploy_id).await? else { return Ok(()) };
    let row = deploy::find(engine, deploy_id).await?;
    let host = engine.host(&service.server_id).await?;
    // This holds one of the few places of the server, which new versions need to go live.
    let Ok(answers) = timeout(LOOK_FOR, ask_all(&*host, &row, &names, AT_ONCE)).await else {
        return Ok(());
    };
    let mut silent = answers?;
    silent.retain(|(_, _, answer)| *answer == Answer::Silent);
    // Going back together with a database stops the app without waiting for this.
    if may_restart(db, service_id, deploy_id).await?.is_none() {
        return Ok(());
    }
    let restarts = silent.iter().map(async |(name, _, _)| {
        // The same container again, so that nothing it has written is lost.
        host.restart(name, deploy::stop_time(&row)).await?;
        tracing::info!("{name} did not answer, so it was restarted");
        Ok(())
    });
    join_all(restarts).await.into_iter().collect()
}

/// The app, if this version is live, and it is meant to run and to be restarted.
async fn may_restart(
    db: &impl ConnectionTrait,
    service_id: &str,
    deploy_id: &str,
) -> Result<Option<services::Model>> {
    let service = match Found::find_active(db, service_id).await {
        Err(Error::NotFound { .. }) => return Ok(None),
        found => found?.service,
    };
    let may = service.live_deploy_id.as_deref() == Some(deploy_id)
        && is_on(db, service_id).await?
        && !is_stopped(db, service_id).await?
        // A restart would start it, with nobody there.
        && !is_asleep(db, service_id).await?
        && !is_going_back(db, service_id).await?
        && !backups::is_restoring(db, service_id).await?;
    Ok(may.then_some(service))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;

    fn saw(seen: &mut Seen, container: &str, answer: Answer, minute: i64) -> Vec<String> {
        note(seen, &[("dep_1".into(), container.into(), answer)], minute * MINUTE);
        due(seen, 60, minute * MINUTE)
    }

    #[test]
    fn three_looks_in_a_row_without_an_answer_are_needed() {
        let mut seen = Seen::new("dep_1");
        saw(&mut seen, "a", Answer::Answers, 0);
        assert!(saw(&mut seen, "a", Answer::Silent, 1).is_empty());
        assert!(saw(&mut seen, "a", Answer::Silent, 2).is_empty());
        assert!(saw(&mut seen, "a", Answer::Answers, 3).is_empty());
        assert!(saw(&mut seen, "a", Answer::Silent, 4).is_empty());
        assert!(saw(&mut seen, "a", Answer::Silent, 5).is_empty());
        // Docker could not tell, so this look says nothing.
        assert!(saw(&mut seen, "a", Answer::Unknown, 6).is_empty());
        assert_eq!(saw(&mut seen, "a", Answer::Silent, 7), ["dep_1"]);
    }

    #[test]
    fn one_that_never_answered_is_left_alone() {
        let mut seen = Seen::new("dep_1");
        for minute in 0..20 {
            assert!(saw(&mut seen, "a", Answer::Silent, minute).is_empty());
        }
    }

    #[test]
    fn a_new_container_or_a_break_starts_the_count_anew() {
        let mut seen = Seen::new("dep_1");
        saw(&mut seen, "a", Answer::Answers, 0);
        saw(&mut seen, "a", Answer::Silent, 1);
        saw(&mut seen, "a", Answer::Silent, 2);
        assert!(saw(&mut seen, "b", Answer::Silent, 3).is_empty());
        saw(&mut seen, "b", Answer::Silent, 4);
        // Podnest was away.
        assert!(saw(&mut seen, "b", Answer::Silent, 30).is_empty());
        saw(&mut seen, "b", Answer::Silent, 31);
        // The same minute again.
        assert!(saw(&mut seen, "b", Answer::Silent, 31).is_empty());
        // It was stopped, or sleeps.
        assert!(saw(&mut seen, "", Answer::Unknown, 32).is_empty());
        assert!(saw(&mut seen, "b", Answer::Silent, 33).is_empty());
    }

    #[test]
    fn an_app_that_starts_slowly_gets_its_time() {
        let mut seen = Seen::new("dep_1");
        saw(&mut seen, "a", Answer::Answers, 0);
        let due = |seen: &mut Seen, minute| {
            saw(seen, "a", Answer::Silent, minute);
            !due(seen, 600, minute * MINUTE).is_empty()
        };
        for minute in 1..=10 {
            assert!(!due(&mut seen, minute), "{minute}");
        }
        assert!(due(&mut seen, 11));
    }

    /// Which items were started, and when, in seconds. Each takes 12, as an app that hangs does.
    async fn turns(turns: Vec<Turn<(String, bool)>>) -> Vec<(String, u64)> {
        let (start, until) = (Instant::now(), Instant::now() + LOOK_FOR);
        let started = std::sync::Mutex::new(Vec::new());
        take_turns(turns, until, |(name, ends): (String, bool)| {
            started.lock().unwrap().push((name, start.elapsed().as_secs()));
            Box::pin(async move {
                if ends {
                    tokio::time::sleep(Duration::from_secs(12)).await;
                } else {
                    timeout_at(until, std::future::pending::<()>()).await.ok();
                }
            })
        })
        .await;
        assert!(start.elapsed() < LOOK_FOR + Duration::from_secs(13), "{:?}", start.elapsed());
        started.into_inner().unwrap()
    }

    fn turn(
        team: &str,
        name: &str,
        counted: u32,
        last_ms: i64,
        ends: bool,
    ) -> Turn<(String, bool)> {
        Turn { team: team.into(), counted, last_ms, item: (name.into(), ends) }
    }

    #[tokio::test(start_paused = true)]
    async fn many_hanging_apps_of_a_team_do_not_hold_up_another() {
        let mut all: Vec<_> = (0..200).map(|n| turn("a", &format!("a{n}"), 3, n, true)).collect();
        all.extend((0..6).map(|n| turn("b", &format!("b{n}"), 0, 1000, true)));
        let started = turns(all).await;
        let b: Vec<u64> = started.iter().filter(|(n, _)| n.starts_with('b')).map(|s| s.1).collect();
        assert_eq!(b, [0, 0, 12, 12, 24, 24]);
        assert!(started.len() < 40, "{}", started.len());
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_never_answers_ends_the_look_in_time() {
        let all = (0..10).map(|n| turn("a", &format!("a{n}"), 0, n, false)).collect();
        assert_eq!(turns(all).await.len(), AT_ONCE);
    }

    #[tokio::test(start_paused = true)]
    async fn those_that_hang_and_those_that_waited_longest_come_first() {
        let all = vec![
            turn("a", "new", 0, 9, true),
            turn("a", "waited", 0, 1, true),
            turn("a", "hangs", 2, 9, true),
        ];
        let names: Vec<String> = turns(all).await.into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["hangs", "waited", "new"]);
    }

    #[test]
    fn an_app_that_podnest_gave_up_on_does_not_come_first() {
        let mut seen = Seen::new("dep_1");
        saw(&mut seen, "a", Answer::Answers, 0);
        saw(&mut seen, "a", Answer::Silent, 1);
        assert_eq!(counted(&seen, 2 * MINUTE), 1);
        assert_eq!(counted(&seen, 30 * MINUTE), 0);
        seen.gave_up = true;
        assert_eq!(counted(&seen, 2 * MINUTE), 0);
    }
}
