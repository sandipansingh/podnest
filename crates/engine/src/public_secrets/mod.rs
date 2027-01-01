//! Searches the public pages of apps for their own secrets, once for each version that went live.
//! Only for apps where somebody switched it on. Without any, nothing of this runs.
//!
//! It only warns, and never holds up a deploy. What it found is the name of an env var and a file:
//! no value, no part of one and no text around it ever gets into a log, an error, the database or a
//! message. So nothing here may print an answer of the app.
//!
//! An app is asked inside its network, so a login gate changes nothing, and it is no visit.

use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{StreamExt, stream};
use podnest_actions::areas::{
    deploys::open_env,
    public_secrets::{Leak, Seen, all_on, all_seen, blocker, forget, is_on, save_seen},
    services::Found,
};
use podnest_core::{Error, OrInternal, Result};
use podnest_db::{
    entities::{alerts, deploys, domains, servers, services},
    kinds::AlertState,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::notifications::Level;
use tokio::{
    task::spawn_blocking,
    time::{Instant, timeout_at},
};
use url::Url;

use crate::{
    Engine, compose, deploy,
    host::Host,
    repair::{away, may_build, tell},
    sites::live,
    work::Every,
};

mod page;
mod search;

use page::{Page, files_of, on_site};
use search::Search;

const LEAKED: &str = "app.public_secret";

/// On all servers together. Each holds up to about 15 MB of an app's files for a moment.
const AT_ONCE: usize = 2;
/// No other app is begun after this. They come in the next look.
const LOOK_FOR: Duration = Duration::from_secs(45);
/// For all files of one app.
const LONGEST: Duration = Duration::from_secs(60);
const MOST_FILES: usize = 50;
const MOST_BYTES: usize = 20 * 1024 * 1024;
/// Of one file. Also, the files after so much come with the next question.
const MOST_OF_ONE: usize = 5 * 1024 * 1024;
const MOST_REDIRECTS: usize = 5;
/// A longer address is not asked for.
const LONGEST_ADDRESS: usize = 2000;

inventory::submit! {
    Every {
        name: "public_secrets",
        seconds: 60,
        run: |engine| Box::pin(async move { look(&engine).await }),
    }
}

/// Searches the new versions. Each team gets one app at a time, so many apps of one team do not hold
/// up the others.
pub async fn look(engine: &Engine) -> Result<()> {
    let db = engine.cx.db.read();
    let on = all_on(db).await?;
    let open = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(LEAKED))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .all(db)
        .await?;
    if on.is_empty() && open.is_empty() {
        return Ok(());
    }
    let mut seen = all_seen(db).await?;
    let rows = services::Entity::find().filter(services::Column::Id.is_in(&on)).all(db).await?;
    let known: HashSet<&str> = rows.iter().map(|row| &*row.id).collect();
    // They were deleted for good.
    for id in on.iter().filter(|id| !known.contains(&***id)) {
        let tx = engine.cx.db.begin_write().await?;
        forget(&tx, id).await?;
        tx.commit().await?;
    }
    let watched: HashSet<&str> = rows
        .iter()
        .filter(|row| row.deleted_at.is_none() && blocker(row).is_none())
        .map(|row| &*row.id)
        .collect();
    // Nobody looks there any more, and nobody has to hear about that.
    for alert in open {
        if !alert.service_id.as_deref().is_some_and(|id| watched.contains(id)) {
            tell::close(engine, alert, None).await?;
        }
    }

    let mut new = Vec::new();
    for server in servers::Entity::find().all(db).await? {
        let is_needed = rows.iter().any(|row| {
            let live = row.live_deploy_id.as_deref().unwrap_or_default();
            row.server_id == server.id
                && watched.contains(&*row.id)
                && !seen.get(&row.id).is_some_and(|seen| seen.is_done(live))
        });
        if !is_needed || away(&server) || !may_build(engine, &server.id).await? {
            continue;
        }
        for (service, row) in live(engine, &server.id).await? {
            if service.server_id != server.id || !watched.contains(&*service.id) {
                continue;
            }
            let seen = seen.remove(&service.id).filter(|seen| seen.deploy_id == row.id);
            let seen =
                seen.unwrap_or_else(|| Seen { deploy_id: row.id.clone(), ..Seen::default() });
            if !seen.is_done(&row.id) {
                new.push((seen, service, row));
            }
        }
    }
    new.sort_by_key(|(seen, _, row)| (seen.tries, row.id.clone()));
    let mut teams = HashSet::new();
    let mut turns = Vec::new();
    for (seen, service, row) in new {
        let found = match Found::find_active(db, &service.id).await {
            Ok(found) => found,
            Err(Error::NotFound { .. }) => continue,
            Err(error) => return Err(error),
        };
        // A deploy, a backup or a move holds it, and that can take long.
        let is_free = compose::try_lock(&service.id).is_some();
        if is_free && teams.insert(found.place.project.team_id) {
            turns.push((seen, service, row));
        }
    }
    let until = Instant::now() + LOOK_FOR;
    let work = stream::iter(turns).for_each_concurrent(AT_ONCE, async |(seen, service, row)| {
        if Instant::now() >= until {
            return;
        }
        let Err(error) = look_at(engine, &seen, &service, &row).await else { return };
        tracing::error!("the pages of {} could not be searched: {error}", service.id);
        // It counts, or this app would be the first one of its team again and again.
        let at_ms = engine.cx.clock.now_ms();
        let seen = Seen { at_ms, tries: seen.tries + 1, ..seen };
        if let Err(error) = save(engine, &service, &seen).await {
            tracing::error!("the try for {} could not be saved: {error}", service.id);
        }
    });
    work.await;
    Ok(())
}

async fn look_at(
    engine: &Engine,
    before: &Seen,
    service: &services::Model,
    row: &deploys::Model,
) -> Result<()> {
    let (host, hosts) = hosts(engine, service).await?;
    let env = open_env(&engine.cx, row)?;
    let hidden = hosts.clone();
    // Many long values take a moment.
    let search = spawn_blocking(move || Search::new(&env, &hidden)).await.internal()??;
    let on = engine.host(&service.server_id).await?;
    let asked = Asked {
        host: &*on,
        container: &row.id,
        port: deploy::port(row),
        name: &host,
        until: Instant::now() + LONGEST,
    };
    let mut seen = Seen { at_ms: engine.cx.clock.now_ms(), ..before.clone() };
    seen.env_vars_left_out = u32::try_from(search.left_out).unwrap_or(u32::MAX);
    match read_site(&asked, Arc::new(search), &hosts).await? {
        Some(site) => {
            (seen.files, seen.left_out) = (site.files, site.left_out);
            seen.leaks = site.leaks.into_iter().collect();
        }
        None => seen.tries += 1,
    }
    if !is_on(engine.cx.db.read(), &service.id).await? {
        return Ok(());
    }
    // Told before it is saved. A second time says nothing.
    if !seen.leaks.is_empty() {
        let title = format!("Visitors of {} can read one of its secrets", service.name);
        let text = "Podnest found the value of a secret env var in the public pages of the app. Its \
                    page \"Public secrets\" says which one, and in which file. Get a new secret from \
                    whoever gave it to you, and take the old one out of the page.";
        let notice = tell::notice(engine, LEAKED, Level::Error, title, text.to_owned());
        tell::open(engine, service, LEAKED, &notice).await?;
    } else if seen.files > 0 {
        close(engine, service).await?;
    }
    save(engine, service, &seen).await
}

async fn save(engine: &Engine, service: &services::Model, seen: &Seen) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    save_seen(&tx, &service.id, seen).await?;
    tx.commit().await
}

async fn close(engine: &Engine, service: &services::Model) -> Result<()> {
    let open = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(LEAKED))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::ServiceId.eq(&service.id));
    for alert in open.all(engine.cx.db.read()).await? {
        let title = format!("Podnest finds no secret in the pages of {} any more", service.name);
        let text = "If the old one still works somewhere, it is not safe yet: people may have \
                    copied it.";
        let notice = tell::notice(engine, "app.recovered", Level::Success, title, text.to_owned());
        tell::close(engine, alert, Some(&notice)).await?;
    }
    Ok(())
}

/// The name that the app is asked with, and all of its names.
async fn hosts(engine: &Engine, service: &services::Model) -> Result<(String, Vec<String>)> {
    let own = domains::Entity::find()
        .filter(domains::Column::ServiceId.eq(&service.id))
        .filter(domains::Column::Status.eq("active"))
        .filter(domains::Column::Host.not_like("*.%"))
        .order_by_asc(domains::Column::Id)
        .all(engine.cx.db.read())
        .await?;
    let main = own.iter().find(|one| one.redirect_to.is_none() && one.path == "/");
    let main = main.map(|one| one.host.clone());
    let mut all: Vec<String> = own.into_iter().map(|one| one.host).collect();
    all.extend(engine.config.apps_domain.iter().map(|every| format!("{}.{every}", service.slug)));
    let main = main.or_else(|| all.last().cloned()).unwrap_or_else(|| "localhost".to_owned());
    Ok((main, all))
}

struct Asked<'a> {
    host: &'a dyn Host,
    container: &'a str,
    port: u16,
    /// The name of the site.
    name: &'a str,
    until: Instant,
}

#[derive(Default)]
struct Site {
    files: u32,
    left_out: u32,
    leaks: BTreeSet<Leak>,
}

/// Searches the page at `/`, and the scripts and styles that it loads. None if there is no page.
async fn read_site(
    asked: &Asked<'_>,
    search: Arc<Search>,
    hosts: &[String],
) -> Result<Option<Site>> {
    let mut address = Url::parse(&format!("http://{}/", asked.name)).internal()?;
    let mut site = Site::default();
    let mut bytes = 0;
    let mut first = None;
    for _ in 0..=MOST_REDIRECTS {
        let Some(page) = get(asked, &[&address]).await?.pop().flatten() else { return Ok(None) };
        let next = page.to.as_deref().filter(|_| (300..400).contains(&page.status));
        let Some(next) = next.map(|to| on_site(&address, to, hosts)) else {
            first = Some(page);
            break;
        };
        // To another site, or with a secret in it. That one is not asked.
        let Some(next) = next.filter(|next| may_ask(&search, next)) else {
            first = Some(page);
            break;
        };
        address = next;
    }
    let Some(page) = first.filter(|page| page.status < 500) else { return Ok(None) };
    bytes += page.body.len();
    let named = files_of(&String::from_utf8_lossy(&page.body));
    take(&mut site, &search, &address, page).await?;

    let mut known = HashSet::from([address.clone()]);
    let mut waiting = VecDeque::new();
    for file in named.iter().filter_map(|file| on_site(&address, file, hosts)) {
        if !known.insert(file.clone()) {
            continue;
        }
        if waiting.len() + 1 < MOST_FILES && may_ask(&search, &file) {
            waiting.push_back(file);
        } else {
            site.left_out += 1;
        }
    }
    while !waiting.is_empty() && bytes < MOST_BYTES {
        let files: Vec<&Url> = waiting.iter().collect();
        let pages = match get(asked, &files).await {
            Ok(pages) if !pages.is_empty() => pages,
            // What was found until now counts.
            _ => break,
        };
        for page in pages {
            let Some(file) = waiting.pop_front() else { break };
            let Some(page) = page.filter(|page| page.status < 300) else {
                site.left_out += 1;
                continue;
            };
            bytes += page.body.len();
            take(&mut site, &search, &file, page).await?;
        }
    }
    site.left_out += u32::try_from(waiting.len()).unwrap_or(u32::MAX);
    Ok(Some(site))
}

fn may_ask(search: &Search, address: &Url) -> bool {
    address.as_str().len() <= LONGEST_ADDRESS && !search.is_in_address(address.as_str())
}

/// Searches one file. Only names and the path are left of it.
async fn take(site: &mut Site, search: &Arc<Search>, address: &Url, page: Page) -> Result<()> {
    site.files += 1;
    let (search, path) = (search.clone(), address.path().to_owned());
    let found = spawn_blocking(move || {
        let hits = search.look_in(&page.body);
        let leak = |name: &str| Leak { name: name.to_owned(), path: path.clone() };
        (hits.names.into_iter().map(leak).collect::<Vec<_>>(), hits.is_cut || page.is_cut)
    });
    let (leaks, is_cut) = found.await.internal()?;
    site.leaks.extend(leaks);
    site.left_out += u32::from(is_cut);
    Ok(())
}

/// Asks for files one after another, and stops after `$3` bytes. Not with wget: that one follows an
/// address to other hosts. `nc` must not see the end of its input, or some apps give no answer.
const SCRIPT: &str = r#"
cd /dev/shm || exit 1
ip=$(ip -4 -o addr show eth0 | awk '{ sub("/.*", "", $4); print $4; exit }')
[ -n "$ip" ] || exit 1
port=$1 host=$2 most=$3 all=0
shift 3
for path; do
    rm -f in out
    mkfifo in && exec 3<>in || exit 1
    printf 'GET %s HTTP/1.1\r\nHost: %s\r\nUser-Agent: Podnest\r\nAccept: */*\r\nAccept-Encoding: identity\r\nX-Forwarded-Proto: https\r\nX-Forwarded-Host: %s\r\nConnection: close\r\n\r\n' "$path" "$host" "$host" >&3
    timeout 10 nc "$ip" "$port" <&3 3>&- 2>/dev/null | head -c "$most" >out
    exec 3>&-
    echo "file"
    base64 out
    all=$((all + $(wc -c <out)))
    [ "$all" -lt "$most" ] || break
done
"#;

/// The answers to the first of these addresses, in the same order. None where there was none.
async fn get(asked: &Asked<'_>, files: &[&Url]) -> Result<Vec<Option<Page>>> {
    let paths = files.iter().map(|file| match file.query() {
        Some(query) => format!("{}?{query}", file.path()),
        None => file.path().to_owned(),
    });
    let fixed = ["sh", "-c", SCRIPT, "sh", &asked.port.to_string(), asked.name];
    let mut command: Vec<String> = fixed.map(str::to_owned).into();
    command.push(MOST_OF_ONE.to_string());
    command.extend(paths);
    let asking = asked.host.run_beside(asked.container, &command);
    let Ok(said) = timeout_at(asked.until, asking).await else { return Ok(Vec::new()) };
    let said = match said {
        Ok(said) if said.exit_code == 0 => said.out,
        Ok(_) => return Ok(Vec::new()),
        // It may have stopped meanwhile.
        Err(error) => {
            tracing::debug!("{} could not be asked for its pages: {error}", asked.container);
            return Ok(Vec::new());
        }
    };
    spawn_blocking(move || read_answers(&said)).await.internal()
}

fn read_answers(said: &[u8]) -> Vec<Option<Page>> {
    let mut answers: Vec<Vec<u8>> = Vec::new();
    for line in said.split(|one| *one == b'\n') {
        if line == b"file" {
            answers.push(Vec::new());
        } else if let Some(last) = answers.last_mut()
            && STANDARD.decode_vec(line, last).is_err()
        {
            last.clear();
        }
    }
    answers.iter().map(|raw| Page::read(raw, raw.len() >= MOST_OF_ONE)).collect()
}
