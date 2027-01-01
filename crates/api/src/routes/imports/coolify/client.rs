//! Reads a Coolify install. It only ever asks, so nothing changes there.
//!
//! The other side can be anything that a person typed: every answer has a limit, and no error
//! repeats what it said.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{StreamExt, TryStreamExt, stream};
use podnest_actions::areas::imports::{MOST_PLACES, MOST_VARS};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_integrations::network::{Reach, Unreachable};
use reqwest::{Client, StatusCode, header, redirect::Policy};
use serde_json::{Map, Value};
use url::Url;

use super::fields::{self, FIELDS};

/// Every answer together, and one of them. Coolify repeats the whole server in each service, so a
/// large install does need megabytes.
const MOST_BYTES: usize = 24 * 1024 * 1024;
const MOST_IN_ONE: usize = 12 * 1024 * 1024;
const AT_ONCE: usize = 6;
const LONGEST: Duration = Duration::from_secs(180);

/// One thing of Coolify, as its API gives it.
#[derive(Clone, Default)]
pub struct Row(pub Map<String, Value>);

impl Row {
    fn of(value: Value) -> Option<Self> {
        if let Value::Object(fields) = value { Some(Self(fields)) } else { None }
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        debug_assert!(name.is_empty() || FIELDS.contains(&name), "{name} is never read");
        self.0.get(name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Empty texts count as missing.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.get(name)?.as_str().map(str::trim).filter(|text| !text.is_empty())
    }

    pub fn owned(&self, name: &str) -> Option<String> {
        self.text(name).map(str::to_owned)
    }

    /// `None` if it is not there. Some versions write 0 and 1.
    pub fn flag(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            Value::Bool(yes) => Some(*yes),
            Value::Number(number) => Some(number.as_u64() != Some(0)),
            _ => None,
        }
    }

    pub fn yes(&self, name: &str) -> bool {
        self.flag(name) == Some(true)
    }

    pub fn number(&self, name: &str) -> Option<i64> {
        let value = self.get(name)?;
        value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
    }

    pub fn row(&self, name: &str) -> Self {
        self.get(name).cloned().and_then(Self::of).unwrap_or_default()
    }

    /// `None` if there is no such list.
    pub fn rows(&self, name: &str) -> Option<Vec<Self>> {
        self.get(name).and_then(rows)
    }
}

fn rows(value: &Value) -> Option<Vec<Row>> {
    match value {
        Value::Array(all) => Some(all.iter().cloned().filter_map(Row::of).collect()),
        // PHP writes a list whose numbers have gaps as an object.
        Value::Object(all) if all.keys().all(|key| key.parse::<u32>().is_ok()) => {
            Some(all.values().cloned().filter_map(Row::of).collect())
        }
        _ => None,
    }
}

/// How many rows `rows` gives, without a copy of them.
fn count(value: &Value) -> usize {
    match value {
        Value::Array(all) => all.len(),
        Value::Object(all) => all.len(),
        _ => 0,
    }
}

/// What was read. Apps, databases and services also have their `envs`, `storages` and `tasks`, or
/// null where this version of Coolify does not tell. What has tasks also has the `server_timezone`
/// of its server, if that is known.
#[derive(Default)]
pub struct Install {
    /// With their `environments`.
    pub projects: Vec<Row>,
    pub applications: Vec<Row>,
    pub databases: Vec<Row>,
    pub services: Vec<Row>,
    /// The Git servers it is connected to, each with its `kind`, such as `GithubApp`.
    pub git: Vec<Row>,
    pub servers: usize,
}

pub async fn read(url: &str, token: &Secret, wanted: &[String], reach: Reach) -> Result<Install> {
    let coolify = Coolify::new(url, token, reach)?;
    tokio::time::timeout(LONGEST, coolify.install(wanted)).await.unwrap_or_else(|_| {
        Err(Error::conflict(
            "Reading Coolify took over 3 minutes. Bring over a few projects at a time.",
        ))
    })
}

struct Coolify {
    client: Client,
    reach: Reach,
    base: Url,
    bytes: AtomicUsize,
    /// What is left of `fields::MOST`.
    room: Arc<AtomicUsize>,
}

impl Coolify {
    fn new(url: &str, token: &Secret, reach: Reach) -> Result<Self> {
        let wrong = || {
            Error::invalid(
                "url",
                "Enter the address of the Coolify dashboard, such as https://coolify.example.com.",
            )
        };
        let mut base = Url::parse(url.trim()).map_err(|_| wrong())?;
        let login = !base.username().is_empty() || base.password().is_some();
        if !matches!(base.scheme(), "http" | "https") || !base.has_host() || login {
            return Err(wrong());
        }
        // It may be copied from any page of the dashboard.
        base.set_path("/");
        base.set_query(None);
        base.set_fragment(None);
        let token = token.expose().trim();
        let login = header::HeaderValue::from_str(&format!("Bearer {token}"));
        let mut login = login.ok().filter(|_| !token.is_empty()).ok_or_else(refused)?;
        login.set_sensitive(true);
        let headers = [
            (header::AUTHORIZATION, login),
            (header::ACCEPT, header::HeaderValue::from_static("application/json")),
        ];
        let client = Client::builder()
            .user_agent(concat!("Podnest/", env!("CARGO_PKG_VERSION")))
            .default_headers(headers.into_iter().collect())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            // Following one could hand the token to somebody else.
            .redirect(Policy::none());
        let client = reach.guard(client).build().internal()?;
        Ok(Self { client, reach, base, bytes: AtomicUsize::new(0), room: fields::room() })
    }

    async fn install(&self, wanted: &[String]) -> Result<Install> {
        let mut projects = self.list("projects").await?;
        for name in wanted {
            let known = projects.iter().any(|project| is(project, name));
            if !known {
                let message = format!("Coolify has no project \"{name}\", or not for this token.");
                return Err(Error::invalid("projects", message));
            }
        }
        projects.retain(|one| wanted.is_empty() || wanted.iter().any(|name| is(one, name)));
        let mut seen = HashSet::new();
        let mut projects: Vec<_> = projects.iter().filter_map(id).collect();
        projects.retain(|id| seen.insert(id.clone()));
        if projects.len() > MOST_PLACES {
            return Err(too_much());
        }
        let projects: Vec<Row> = stream::iter(projects)
            .map(|id| async move { self.one(&format!("projects/{id}")).await })
            .buffered(AT_ONCE)
            .try_collect()
            .await?;
        let environments: BTreeSet<_> = projects
            .iter()
            .flat_map(|project| project.rows("environments").unwrap_or_default())
            .filter_map(|environment| environment.number("id"))
            .collect();
        if environments.len() > MOST_PLACES {
            return Err(too_much());
        }

        let mut lists = Vec::new();
        for list in ["applications", "databases", "services"] {
            let mut all = self.list(list).await?;
            all.retain(|one| {
                one.number("environment_id").is_some_and(|id| environments.contains(&id))
            });
            lists.push((list, all));
        }
        if lists.iter().map(|(_, all)| all.len()).sum::<usize>() > MOST_PLACES {
            return Err(too_much());
        }
        let mut full = Vec::new();
        for (list, all) in lists {
            let all: Vec<Row> = stream::iter(all)
                .map(|one| self.details(list, one))
                .buffered(AT_ONCE)
                .try_collect()
                .await?;
            full.push(all);
        }
        let vars = full.iter().flatten().filter_map(|one| one.get("envs")).map(count);
        // Every env var has a copy for previews, which stays there.
        if vars.sum::<usize>() > 2 * MOST_VARS {
            return Err(too_much());
        }
        let servers = self.maybe("servers").await?.as_ref().and_then(rows).unwrap_or_default();
        self.add_time_zones(&servers, &mut full).await?;
        let [applications, databases, services] =
            <[Vec<Row>; 3]>::try_from(full).unwrap_or_default();

        let mut git = Vec::new();
        for (path, kind) in
            [("github-apps", "GithubApp"), ("gitlab-apps", "GitlabApp"), ("gitea-apps", "GiteaApp")]
        {
            for mut row in self.maybe(path).await?.as_ref().and_then(rows).unwrap_or_default() {
                row.0.insert("kind".into(), kind.into());
                git.push(row);
            }
        }
        Ok(Install { projects, applications, databases, services, git, servers: servers.len() })
    }

    /// Coolify reads the times of tasks in the time zone of the server they run on.
    async fn add_time_zones(&self, servers: &[Row], full: &mut [Vec<Row>]) -> Result<()> {
        let has_tasks = |row: &&mut Row| row.get("tasks").is_some_and(|tasks| count(tasks) > 0);
        let mut with_tasks: Vec<_> = full.iter_mut().flatten().filter(has_tasks).collect();
        let zone = |server: &Row| server.row("settings").owned("server_timezone");
        let zones: BTreeSet<_> = servers.iter().map(zone).collect();
        if with_tasks.is_empty() || zones.iter().all(Option::is_none) {
            return Ok(());
        }
        let mut by_id = HashMap::new();
        // Which server it is only matters if they differ.
        if zones.len() > 1 {
            if servers.len() > MOST_PLACES {
                return Err(too_much());
            }
            for server in servers {
                let (Some(id), Some(zone)) = (id(server), zone(server)) else { continue };
                let there = self.maybe(&format!("servers/{id}/resources")).await?;
                for one in there.as_ref().and_then(rows).unwrap_or_default() {
                    by_id.extend(one.owned("uuid").map(|id| (id, zone.clone())));
                }
            }
        }
        for row in &mut with_tasks {
            let own = row.text("uuid").and_then(|id| by_id.get(id));
            let only = zones.first().filter(|_| zones.len() == 1).and_then(Option::as_ref);
            if let Some(zone) = own.or(only) {
                row.0.insert("server_timezone".into(), zone.as_str().into());
            }
        }
        Ok(())
    }

    /// Adds what the list leaves out.
    async fn details(&self, list: &str, mut row: Row) -> Result<Row> {
        let Some(id) = id(&row) else { return Err(not_coolify()) };
        let path = format!("{list}/{id}");
        // A field that is only there for tokens that may read secrets. It is there even if it is
        // empty or locked.
        let secret = match list {
            "applications" => "dockerfile",
            "databases" => "internal_db_url",
            _ => "docker_compose_raw",
        };
        if list != "databases" {
            row = self.one(&path).await?;
            for (name, part) in [("storages", "storages"), ("tasks", "scheduled-tasks")] {
                let part = self.maybe(&format!("{path}/{part}")).await?;
                row.0.insert(name.into(), part.unwrap_or_default());
            }
        }
        let envs = self.maybe(&format!("{path}/envs")).await?.unwrap_or_default();
        let hidden = |env: &Row| !env.has("value") && !env.yes("is_shown_once");
        if !row.has(secret) || rows(&envs).unwrap_or_default().iter().any(hidden) {
            return Err(Error::invalid(
                "token",
                "This token may not read secrets. Make a new one in Coolify, as an owner or admin \
                 of the team, with the permission read:sensitive.",
            ));
        }
        row.0.insert("envs".into(), envs);
        Ok(row)
    }

    async fn list(&self, path: &str) -> Result<Vec<Row>> {
        rows(&self.get(path).await?.ok_or_else(not_coolify)?).ok_or_else(not_coolify)
    }

    async fn one(&self, path: &str) -> Result<Row> {
        self.get(path).await?.and_then(Row::of).ok_or_else(not_coolify)
    }

    /// For what older versions do not have.
    async fn maybe(&self, path: &str) -> Result<Option<Value>> {
        self.get(path).await
    }

    /// `None` if there is no such thing.
    async fn get(&self, path: &str) -> Result<Option<Value>> {
        let url = self.base.join(&format!("api/v1/{path}")).internal()?;
        self.reach.check_url(&url).map_err(unreachable)?;
        loop {
            let answer =
                self.client.get(url.clone()).send().await.map_err(|error| failed(&error))?;
            match answer.status() {
                StatusCode::OK => return self.json(answer).await.map(Some),
                StatusCode::NOT_FOUND => return Ok(None),
                // It says 400 for a token that belongs to no team.
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST => {
                    return Err(refused());
                }
                StatusCode::TOO_MANY_REQUESTS => {
                    // By itself it allows 200 requests a minute.
                    let wait = answer.headers().get(header::RETRY_AFTER);
                    let wait = wait.and_then(|wait| wait.to_str().ok()?.parse().ok());
                    let wait = Duration::from_secs(wait.unwrap_or(10).clamp(1, 60));
                    tokio::time::sleep(wait).await;
                }
                status if status.is_redirection() => {
                    return Err(Error::invalid(
                        "url",
                        "Coolify sent Podnest to another address. Enter the final address, with \
                         https:// if it has a certificate.",
                    ));
                }
                status => {
                    let message = format!("Coolify answered with the error {}.", status.as_u16());
                    return Err(Error::conflict(message));
                }
            }
        }
    }

    async fn json(&self, mut answer: reqwest::Response) -> Result<Value> {
        let mut body = Vec::new();
        let too_long =
            || Error::conflict("Coolify sent too much. Bring over a few projects at a time.");
        while let Some(piece) = answer.chunk().await.map_err(|error| failed(&error))? {
            let all = self.bytes.fetch_add(piece.len(), Ordering::Relaxed) + piece.len();
            if all > MOST_BYTES || body.len() + piece.len() > MOST_IN_ONE {
                return Err(too_long());
            }
            body.extend_from_slice(&piece);
        }
        let room = self.room.clone();
        let read = tokio::task::spawn_blocking(move || fields::read(&body, &room)).await;
        // The error of serde can quote the answer, so it is left out.
        read.internal()?.map_err(|_| {
            if self.room.load(Ordering::Relaxed) == 0 { too_long() } else { not_coolify() }
        })
    }
}

fn is(project: &Row, name: &str) -> bool {
    [project.text("uuid"), project.text("name")].contains(&Some(name.trim()))
}

/// It becomes part of an address, so nothing else may be in it.
fn id(row: &Row) -> Option<String> {
    let plain = |id: &&str| id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    row.text("uuid").filter(plain).map(str::to_owned)
}

fn too_much() -> Error {
    let message = "This is too much for one import. Bring over a few projects at a time.";
    Error::invalid("projects", message)
}

fn not_coolify() -> Error {
    Error::invalid("url", "At this address is no Coolify that Podnest understands.")
}

fn refused() -> Error {
    Error::invalid(
        "token",
        "Coolify refused the token. Check that it is right, that the API is switched on in \
         Coolify's settings, and that this server's address is allowed there.",
    )
}

fn unreachable(error: Unreachable) -> Error {
    match error.refusal("This Coolify") {
        Some(refusal) => Error::invalid("url", refusal.public_message()),
        None => Error::invalid("url", "Coolify could not be reached. Check the address."),
    }
}

fn failed(error: &reqwest::Error) -> Error {
    if let Some(error) = Unreachable::within(error) {
        unreachable(error)
    } else if error.is_timeout() {
        Error::conflict("Coolify did not answer in time.")
    } else if error.is_connect() {
        unreachable(Unreachable::Failed)
    } else {
        Error::conflict("Coolify's answer was cut off. Try again.")
    }
}
