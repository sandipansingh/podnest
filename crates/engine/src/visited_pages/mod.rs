//! Opens the most visited pages of an app in its live and its new version, before the new one goes
//! live. Only for apps where somebody switched it on.
//!
//! A page that works in the live version and is broken in the new one ends the deploy, so the live
//! version stays. Everything else is only a note in the log, above all whatever goes wrong here:
//! this must never be in the way of a version that works.
//!
//! Both are asked inside their network, without cookies. It does not count as a visit.

use std::{collections::BTreeMap, time::Duration};

use anyhow::Context;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use podnest_actions::areas::{
    request_logs,
    services::{Found, Reach},
    visited_pages::{all, forget, most_visited, of},
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{deploys, services},
    kinds::DeployTrigger,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use tokio::time::{sleep, timeout};

use crate::{
    Engine,
    deploy::{self, facts, log},
    host::Host,
    work::Every,
};

const SCRIPT: &str = include_str!("ask.sh");
const AGENT: &str = concat!("Podnest/", env!("CARGO_PKG_VERSION"), " (check before going live)");

/// For everything here. Whoever else needs the app waits meanwhile.
const MOST: Duration = Duration::from_secs(60);
/// For all pages of one version, and for the second look at those that seem broken. Each page has 5
/// seconds.
const FOR_ALL: Duration = Duration::from_secs(20);
const FOR_AGAIN: Duration = Duration::from_secs(8);
/// The start of the container that asks, and the last page.
const AROUND: Duration = Duration::from_secs(20);
/// Before the second look. Some apps say 503 for a moment after their start.
const WARM_UP: Duration = Duration::from_secs(4);
/// In the reason of a deploy that ended here, and so how the next one knows about it.
const STAYS: &str = "So this version did not go live.";
/// How many pages a text names.
const MOST_NAMED: usize = 5;

/// What may not stand in the first line of a request as it is.
const PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'\\')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

inventory::submit! {
    Every {
        name: "visited_pages.tidy",
        seconds: 60 * 60,
        run: |engine| Box::pin(async move { forget_deleted(&engine).await }),
    }
}

async fn forget_deleted(engine: &Engine) -> Result<()> {
    let db = &engine.cx.db;
    for id in all(db.read()).await? {
        if services::Entity::find_by_id(&id).one(db.read()).await?.is_none() {
            let tx = db.begin_write().await?;
            forget(&tx, &id).await?;
            tx.commit().await?;
        }
    }
    Ok(())
}

/// Fails only if a page that works in the live version is broken in this new one.
pub(crate) async fn check(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    log: &log::Writer,
) -> Result<()> {
    let compared = timeout(MOST, compare(engine, host, found, row, log)).await;
    match compared {
        Ok(Ok(None)) => Ok(()),
        Ok(Ok(Some(broken))) => Err(Error::conflict(broken)),
        Err(_) => {
            let seconds = MOST.as_secs();
            log.say(&format!("Opening them took over {seconds} seconds, so this is not checked"))
                .await;
            Ok(())
        }
        Ok(Err(error)) => {
            tracing::warn!("the most visited pages of {} were not opened: {error}", row.id);
            log.say("The most visited pages could not be opened, so this is not checked").await;
            Ok(())
        }
    }
}

/// What is broken, as a person should read it.
async fn compare(
    engine: &Engine,
    host: &dyn Host,
    found: &Found,
    row: &deploys::Model,
    log: &log::Writer,
) -> Result<Option<String>> {
    let (db, id) = (&engine.cx.db, &found.service.id);
    let chosen = of(db.read(), id).await?;
    if !chosen.on || Reach::read(&row.settings.0) != Reach::Public {
        return Ok(None);
    }
    let not = async |why: &str| {
        log.say(&format!("The most visited pages are not opened: {why}")).await;
        Ok(None)
    };
    if !request_logs::is_on(db.read(), id).await? {
        return not("the request log of this app is off").await;
    }
    // Another version may have gone live while this one was built.
    let service = services::Entity::find_by_id(id).one(db.read()).await?;
    let Some(live) = service.and_then(|service| service.live_deploy_id) else {
        return not("no version is live yet").await;
    };
    let live = deploys::Entity::find().filter(deploys::Column::Id.eq(live)).one(db.read()).await?;
    let live = live.context("the live version is not in the database").internal()?;
    if let Some(why) = wanted_anyway(engine, row, &live).await? {
        return not(why).await;
    }
    if !host.state(&live.id).await?.is_some_and(|state| state.running) {
        return not("the live version does not run now").await;
    }
    let pages = most_visited(db, id, &chosen.skip, engine.cx.clock.now_ms()).await?;
    if pages.is_empty() {
        return not("no page had enough visits in the last days").await;
    }
    let paths: Vec<&str> = pages.iter().map(|page| &*page.path).collect();
    let site = facts::address(engine, found).await?.unwrap_or_else(|| "localhost".to_owned());
    log.say(&format!("Opening the {} most visited pages in both versions", paths.len())).await;

    let before = ask(host, &live, &site, &paths, FOR_ALL).await?;
    let work: Vec<&str> = with(&before, &paths, works);
    if work.is_empty() {
        return not("none of them opens in the live version without signing in").await;
    }
    let after = ask(host, row, &site, &work, FOR_ALL).await?;
    let mut broken: Vec<&str> = with(&after, &work, is_broken);
    let mut statuses = after.clone();
    if !broken.is_empty() {
        sleep(WARM_UP).await;
        // Once more in both, so that neither a slow start nor a page that was taken away just now
        // ends the deploy.
        let again = ask(host, &live, &site, &broken, FOR_AGAIN).await?;
        broken = with(&again, &broken, works);
        statuses = ask(host, row, &site, &broken, FOR_AGAIN).await?;
        broken = with(&statuses, &broken, is_broken);
    }
    if !broken.is_empty() {
        return Ok(Some(reason(&broken, &statuses)));
    }
    for line in notes(&work, &after) {
        log.say(&line).await;
    }
    Ok(None)
}

/// Why a person wants this version as it is. Above all, the way back from a bad version must be open:
/// what only the bad one had is missing then.
async fn wanted_anyway(
    engine: &Engine,
    row: &deploys::Model,
    live: &deploys::Model,
) -> Result<Option<&'static str>> {
    let db = engine.cx.db.read();
    let of_app = || deploys::Entity::find().filter(deploys::Column::ServiceId.eq(&row.service_id));
    if let Some(commit) =
        row.commit_sha.as_ref().filter(|sha| live.commit_sha.as_ref() != Some(*sha))
    {
        let before = of_app()
            .filter(deploys::Column::CommitSha.eq(commit))
            .filter(deploys::Column::LiveAt.is_not_null());
        if before.one(db).await?.is_some() {
            return Ok(Some("this commit was live before"));
        }
    }
    let last = of_app()
        .filter(deploys::Column::Number.lt(row.number))
        .order_by_desc(deploys::Column::Number)
        .one(db)
        .await?;
    // Without a commit, a program that deploys by itself could bring anything the second time.
    let again = match row.trigger {
        DeployTrigger::Manual => true,
        DeployTrigger::Api => row.commit_sha.is_some(),
        _ => false,
    };
    let refused = last.filter(|last| {
        again
            && last.commit_sha == row.commit_sha
            && last.reason.as_ref().is_some_and(|reason| reason.contains(STAYS))
    });
    Ok(refused.map(|_| "somebody deployed the same version again"))
}

/// The status of each page that answered.
type Statuses = BTreeMap<String, u16>;

async fn ask(
    host: &dyn Host,
    row: &deploys::Model,
    site: &str,
    paths: &[&str],
    time: Duration,
) -> Result<Statuses> {
    if paths.is_empty() {
        return Ok(Statuses::new());
    }
    let (port, seconds) = (deploy::port(row).to_string(), time.as_secs().to_string());
    let command = ["sh", "-c", SCRIPT, "sh", &port, &seconds, site, AGENT].map(str::to_owned);
    let encoded = paths.iter().map(|path| utf8_percent_encode(path, PATH).to_string());
    let command: Vec<String> = command.into_iter().chain(encoded).collect();
    let output = timeout(time + AROUND, host.run_beside(&row.id, &command)).await.internal()??;
    Ok(read(&String::from_utf8_lossy(&output.out), paths))
}

/// What the script printed: the place of a page in the list, and its status.
fn read(text: &str, paths: &[&str]) -> Statuses {
    let line = |line: &str| {
        let (number, status) = line.trim().split_once(' ')?;
        let path = paths.get(number.parse::<usize>().ok()?)?;
        Some(((*path).to_owned(), status.parse().ok()?))
    };
    text.lines().filter_map(line).collect()
}

fn with<'a>(statuses: &Statuses, paths: &[&'a str], is: fn(u16) -> bool) -> Vec<&'a str> {
    let fits = |path: &&&str| statuses.get(**path).is_some_and(|status| is(*status));
    paths.iter().filter(fits).copied().collect()
}

/// A redirect does not count: it often leads to the same place for every page, such as a login.
fn works(status: u16) -> bool {
    (200..300).contains(&status)
}

fn is_broken(status: u16) -> bool {
    matches!(status, 404 | 410 | 500..)
}

fn reason(broken: &[&str], statuses: &Statuses) -> String {
    let named: Vec<String> = broken
        .iter()
        .take(MOST_NAMED)
        .map(|path| format!("{path} (status {})", statuses.get(*path).copied().unwrap_or_default()))
        .collect();
    let more = match broken.len().saturating_sub(MOST_NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let what = match broken.len() {
        1 => "A page that people visit works".to_owned(),
        count => format!("{count} pages that people visit work"),
    };
    format!(
        "{what} in the live version but not in this one: {}{more}. {STAYS} To let it go live anyway, \
         deploy the same version once more. What you took away for good, you can name under \"Page \
         check\" of the app.",
        named.join(", ")
    )
}

fn notes(work: &[&str], after: &Statuses) -> Vec<String> {
    let mut lines = Vec::new();
    let mut fine = 0;
    for path in work {
        let what = match after.get(*path) {
            Some(status) if works(*status) => {
                fine += 1;
                continue;
            }
            None => "did not answer in time".to_owned(),
            Some(status @ 300..=399) => format!("leads to another page now (status {status})"),
            Some(401 | 403) => "asks visitors to sign in now".to_owned(),
            Some(status) => format!("answers with status {status} now"),
        };
        lines.push(format!("Look at {path}: it {what}"));
    }
    lines.push(format!("{fine} of {} pages work as before", work.len()));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statuses(all: &[(&str, u16)]) -> Statuses {
        all.iter().map(|(path, status)| ((*path).to_owned(), *status)).collect()
    }

    #[test]
    fn what_the_script_prints_is_read() {
        let paths = ["/", "/a b", "/c"];
        let text = "0 200\nTerminated\n2 404\n7 200\n1 \n";
        assert_eq!(read(text, &paths), statuses(&[("/", 200), ("/c", 404)]));
    }

    #[test]
    fn a_path_cannot_add_a_line_or_a_query() {
        let encoded = utf8_percent_encode("/a b?c=1\r\nHost: x/ü/%", PATH).to_string();
        assert_eq!(encoded, "/a%20b%3Fc=1%0D%0AHost:%20x/%C3%BC/%25");
    }

    #[test]
    fn only_a_page_that_is_gone_or_fails_is_broken() {
        for status in [404, 410, 500, 503] {
            assert!(is_broken(status) && !works(status), "{status}");
        }
        for status in [200, 204, 301, 302, 400, 401, 403, 405, 429] {
            assert!(!is_broken(status), "{status}");
        }
        assert!(!works(302) && !works(401));
    }

    #[test]
    fn the_reason_names_the_pages_but_not_all_of_many() {
        let one = reason(&["/prices"], &statuses(&[("/prices", 404)]));
        assert!(one.contains("A page that people visit works"), "{one}");
        assert!(one.contains("/prices (status 404)."), "{one}");
        let paths = ["/1", "/2", "/3", "/4", "/5", "/6", "/7"];
        let many = reason(&paths, &paths.iter().map(|path| ((*path).to_owned(), 500)).collect());
        assert!(many.contains("7 pages that people visit work"), "{many}");
        assert!(many.contains("/5 (status 500) and 2 more."), "{many}");
    }

    #[test]
    fn a_page_that_is_slow_or_moved_is_only_a_note() {
        let after = statuses(&[("/", 200), ("/old", 301), ("/me", 401)]);
        let lines = notes(&["/", "/old", "/me", "/slow"], &after);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].contains("/old") && lines[0].contains("status 301"));
        assert!(lines[1].contains("sign in"));
        assert!(lines[2].contains("/slow: it did not answer in time"));
        assert_eq!(lines[3], "1 of 4 pages work as before");
    }
}
