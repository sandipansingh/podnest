//! Looks every night for new known holes in the apps that run, and tells their team once about each.
//!
//! Nothing here runs or stays in memory while no server is watched. The scanner and its list are
//! downloaded for each check and removed afterwards, see `server_safety::images`.

mod message;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    time::Duration,
};

use podnest_actions::areas::{
    hole_watch::{self as area, FoundHoles, HANDLER, LastCheck},
    notifications,
    server_safety::{Hole, ScannedApp},
    services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::{entities::servers, kinds::EnvironmentKind, queue::JobKind, sea_orm::EntityTrait};
use tokio::time::timeout;

use crate::{
    Engine,
    commands::run_of,
    deploy::SERVICE,
    host::{Files, Host},
    server_safety::{Holes, SCANNER, Scanner, leave, turn},
    work::{Every, Handler},
};

/// Of one check. What is left then comes first the next time.
const LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
/// Of one service, such as a Compose project with many parts.
const MOST_CONTAINERS: usize = 20;
/// Of one service. No honest image comes near it.
const MOST_TOLD: usize = 2000;

inventory::submit! {
    Every { name: "hole_watch", seconds: 5 * 60, run: |engine| Box::pin(async move {
        order_due(&engine).await
    }) }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: HANDLER,
        run: |engine, job, stop| Box::pin(async move {
            let image = engine.scanner.get().map_or(SCANNER, String::as_str);
            let id = &job.server_id;
            tokio::select! {
                () = stop.cancelled() => Err(Error::conflict("It was stopped.")),
                result = async {
                    match engine.host(id).await {
                        Ok(host) => check(&engine, &*host, image, id).await,
                        Err(error) => end(&engine, id, Some(error.public_message())).await,
                    }
                } => result,
            }
        }),
    }
}

/// Orders the checks whose hour has come.
#[doc(hidden)]
pub async fn order_due(engine: &Engine) -> Result<()> {
    let cx = &engine.cx;
    for (server_id, watch) in area::watched(cx.db.read()).await? {
        let now = cx.clock.now_ms();
        let last = area::last(cx.db.read(), &server_id).await?.unwrap_or_default();
        if watch.after(last.ordered_at)?.is_none_or(|due| due > now) {
            continue;
        }
        let tx = cx.db.begin_write().await?;
        if servers::Entity::find_by_id(&server_id).one(&*tx).await?.is_none() {
            area::forget_server(&tx, &server_id).await?;
        } else if area::watch(&*tx, &server_id).await?.is_some()
            && !area::is_busy(&*tx, &server_id).await?
        {
            area::order(&tx, &server_id, now).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

/// Checks everything that runs on a server.
#[doc(hidden)]
pub async fn check(engine: &Engine, host: &dyn Host, image: &str, server_id: &str) -> Result<()> {
    let scanner = Scanner { host, image };
    if area::watch(engine.cx.db.read(), server_id).await?.is_none() {
        // Podnest may have ended in the middle of a check, and the list is large.
        return leave(engine, &scanner, server_id).await;
    }
    let result = timeout(LIMIT, look_at_all(engine, &scanner, server_id)).await;
    leave(engine, &scanner, server_id).await?;
    let problem = match result {
        Ok(Ok(())) => None,
        Ok(Err(error)) => {
            tracing::warn!("a check for known holes failed: {error}");
            Some(error.public_message())
        }
        Err(_) => Some(
            "There was not enough time for all apps. The rest comes first the next time.".into(),
        ),
    };
    end(engine, server_id, problem).await
}

/// Saves how a check ended. It is no failed job: the page of the holes says what went wrong.
async fn end(engine: &Engine, server_id: &str, problem: Option<String>) -> Result<()> {
    let cx = &engine.cx;
    let tx = cx.db.begin_write().await?;
    // Switched off meanwhile.
    if area::watch(&*tx, server_id).await?.is_some() {
        let last = area::last(&*tx, server_id).await?.unwrap_or_default();
        let last = LastCheck { ended_at: Some(cx.clock.now_ms()), problem, ..last };
        area::save_last(&tx, server_id, &last).await?;
    }
    tx.commit().await
}

async fn look_at_all(engine: &Engine, scanner: &Scanner<'_>, server_id: &str) -> Result<()> {
    let db = engine.cx.db.read();
    forget_gone(engine).await?;
    let mut containers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let running = scanner.host.list().await?.into_iter().filter(|container| container.running);
    // Somebody's command is gone soon, and it runs the same image.
    for container in running.filter(|container| run_of(container).is_none()) {
        if let Some(service) = container.labels.get(SERVICE) {
            containers.entry(service.clone()).or_default().push(container.id);
        }
    }
    let ordered_at = area::last(db, server_id).await?.unwrap_or_default().ordered_at;
    let mut services = Vec::new();
    for (id, mut containers) in containers {
        let at = area::found(db, &id).await?.map(|found| found.at);
        // Done before a crash of Podnest, which starts the check again.
        let done = at.is_some_and(|at| at >= ordered_at);
        if !done && is_watched(engine, server_id, &id).await? {
            containers.sort();
            services.push((at, id, containers));
        }
    }
    if services.is_empty() {
        return Ok(());
    }
    // Who waited longest comes first, so that a slow app never keeps the others out for good.
    services.sort();
    {
        let _turn = turn(server_id).await;
        scanner.prepare().await?;
    }
    for (_, service_id, containers) in services {
        let result = look_at(scanner, server_id, containers).await;
        match save(engine, server_id, &service_id, result).await {
            Ok(true) => {}
            Ok(false) => break,
            // The other apps do not have to wait for the next night.
            Err(error) => tracing::warn!("the holes of {service_id} were not saved: {error}"),
        }
    }
    Ok(())
}

/// Previews are left out: they are gone soon, and the app itself says the same.
async fn is_watched(engine: &Engine, server_id: &str, service_id: &str) -> Result<bool> {
    match Found::find_active(engine.cx.db.read(), service_id).await {
        Ok(Found { service, place }) => {
            Ok(service.server_id == server_id && place.environment.kind != EnvironmentKind::Preview)
        }
        Err(Error::NotFound { .. }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Services that the bin gave up.
async fn forget_gone(engine: &Engine) -> Result<()> {
    let db = &engine.cx.db;
    for id in area::all_found(db.read()).await?.into_keys() {
        if matches!(Found::find(db.read(), &id).await, Err(Error::NotFound { .. })) {
            let tx = db.begin_write().await?;
            area::forget_service(&tx, &id).await?;
            tx.commit().await?;
        }
    }
    Ok(())
}

/// The holes in all images of one service.
async fn look_at(scanner: &Scanner<'_>, server_id: &str, containers: Vec<String>) -> Result<Holes> {
    if containers.len() > MOST_CONTAINERS {
        return Err(Error::conflict(format!(
            "It has more than {MOST_CONTAINERS} containers, which is too much for a check."
        )));
    }
    let mut holes = Holes::default();
    for container in containers {
        let _turn = turn(server_id).await;
        scanner.holes(Files::OfContainer(container), &mut holes).await?;
        if let Some(problem) = holes.problem() {
            return Err(Error::conflict(problem));
        }
    }
    Ok(holes)
}

/// Saves what was found together with the message about it, so that each hole is told once also if
/// Podnest ends in between. False if the server is not watched any more.
#[doc(hidden)]
pub async fn save(
    engine: &Engine,
    server_id: &str,
    service_id: &str,
    result: Result<Holes>,
) -> Result<bool> {
    let cx = &engine.cx;
    let tx = cx.db.begin_write().await?;
    let Some(watch) = area::watch(&*tx, server_id).await? else { return Ok(false) };
    let found = match Found::find_active(&*tx, service_id).await {
        // Deleted while it was looked at.
        Err(Error::NotFound { .. }) => return Ok(true),
        found => found?,
    };
    let told = area::found(&*tx, service_id).await?.map(|before| before.told).unwrap_or_default();
    let (mut app, told) = match result {
        // It is not known what is still there, so nothing is forgotten.
        Err(error) => {
            (ScannedApp { problem: Some(error.public_message()), ..Default::default() }, told)
        }
        Ok(holes) => {
            let (new, told) = compare(&holes.all, &told, |hole| {
                hole.fixed_in.is_some() && watch.tell_about.wants(hole.severity)
            });
            if !new.is_empty() {
                let domain = engine.config.dashboard_domain.as_deref();
                let notice = message::about(&found, &new, domain, cx.clock.now_ms());
                let team = &found.place.project.team_id;
                let about = Some(service_id);
                notifications::send_about(&tx, &*cx.clock, team, about, &notice).await?;
            }
            (holes.sum_up(), told)
        }
    };
    app.service_id = found.service.id.clone();
    app.name = found.service.name.clone();
    let row = FoundHoles { at: cx.clock.now_ms(), server_id: server_id.to_owned(), app, told };
    area::save_found(&tx, service_id, &row).await?;
    tx.commit().await?;
    Ok(true)
}

/// The holes to tell about now, the worst first and each once, and all that the team knows then. One
/// that went away is forgotten: if it comes back, that is news again.
fn compare(
    holes: &HashSet<Hole>,
    told: &[String],
    wanted: impl Fn(&Hole) -> bool,
) -> (Vec<Hole>, Vec<String>) {
    let there: HashSet<&str> = holes.iter().map(|hole| hole.id.as_str()).collect();
    let mut told: BTreeSet<String> =
        told.iter().filter(|id| there.contains(id.as_str())).cloned().collect();
    let mut wanted: Vec<_> = holes.iter().filter(|hole| wanted(hole)).collect();
    wanted.sort();
    let mut new = Vec::new();
    for hole in wanted {
        if told.len() < MOST_TOLD && told.insert(hole.id.clone()) {
            new.push(hole.clone());
        }
    }
    (new, told.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use podnest_actions::areas::server_safety::Severity;

    use super::*;

    fn hole(severity: Severity, id: &str, program: &str, fixed: bool) -> Hole {
        Hole {
            severity,
            id: id.into(),
            program: program.into(),
            version: "1".into(),
            fixed_in: fixed.then(|| "2".into()),
        }
    }

    #[test]
    fn each_hole_is_told_once_until_it_went_away() {
        use Severity::*;
        let fixable = |hole: &Hole| hole.fixed_in.is_some() && hole.severity <= High;
        let ids = |new: &[Hole]| new.iter().map(|hole| hole.id.clone()).collect::<Vec<_>>();
        let mut holes = HashSet::from([
            hole(High, "CVE-2", "curl", true),
            hole(Critical, "CVE-9", "zlib", true),
            // The same one in two programs.
            hole(High, "CVE-2", "libcurl", true),
            hole(Critical, "CVE-3", "bash", false),
            hole(Low, "CVE-4", "sed", true),
        ]);
        let (new, told) = compare(&holes, &[], fixable);
        assert_eq!(
            (ids(&new), told.clone()),
            (vec!["CVE-9".into(), "CVE-2".into()], ids(&new).into_iter().rev().collect())
        );
        let (new, told) = compare(&holes, &told, fixable);
        assert_eq!((new.len(), told.len()), (0, 2));

        // Somebody closed it at last.
        holes.insert(hole(Critical, "CVE-3", "bash", true));
        let (new, told) = compare(&holes, &told, fixable);
        assert_eq!(ids(&new), ["CVE-3"]);

        // A choice for fewer messages does not forget the others.
        let (_, told) = compare(&holes, &told, |hole| hole.severity == Critical);
        assert_eq!(told, ["CVE-2", "CVE-3", "CVE-9"]);

        holes.retain(|hole| hole.id != "CVE-9");
        let (_, told) = compare(&holes, &told, fixable);
        assert_eq!(told, ["CVE-2", "CVE-3"]);
        holes.insert(hole(Critical, "CVE-9", "zlib", true));
        assert_eq!(ids(&compare(&holes, &told, fixable).0), ["CVE-9"]);
    }
}
