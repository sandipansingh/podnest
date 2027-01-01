//! Turns a project into plain Docker Compose files that run without Podnest.
//!
//! There is one folder for each environment, with a `compose.yaml` and an `.env.example`. No file
//! holds a secret that Podnest knows: it is only named in `.env.example`, and its owner fills it in.
//! Only if a person asks for it, there is an `.env` with the values too.

mod action;
#[cfg(test)]
mod catalog_tests;
mod databases;
mod docker;
#[cfg(test)]
mod docker_tests;
mod known;
mod stacks;
#[cfg(test)]
mod stacks_tests;
#[cfg(test)]
mod tests;
mod yaml;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
};

use podnest_core::{Error, OrInternal, Result, Secret, slug};
use podnest_db::{
    entities::{databases as database_rows, deploys, domains, env_vars, environments, services},
    kinds::{EnvironmentKind, ScopeType, ServiceKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::databases::DatabaseEngine;
use url::Url;

pub use self::action::{ExportProject, everything, places};
use self::{
    known::Known,
    yaml::{Yaml, plain},
};
use super::{
    databases as database_area,
    deploys::scopes,
    env_vars::open,
    environments::Place,
    services::{AppSettings, Found, Reach, SourceSpec, start_line},
};
use crate::Cx;

/// Images that Podnest built. They are only on its server, and nobody may offer another one under
/// the same name on Docker Hub.
const OWN_IMAGES: &str = "podnest-app/";
/// The first port that an app gets on the computer that runs the files.
const FIRST_PORT: u16 = 8080;
/// Where an app listens if its deploy does not say, as in `engine`.
const APP_PORT: u16 = 8080;
/// As many processes and threads as in `engine`, against programs that start others without end.
const MOST_PROCESSES: u32 = 4096;

/// What an export may hold besides. Both are for people only, never for an AI.
#[derive(Clone, Copy, Debug, Default)]
pub struct Including {
    /// Compose projects and one-click services. Someone may have typed a password into their files,
    /// which are never shown otherwise. Whoever exports them must be allowed to change them.
    pub stacks: bool,
    /// The secret values, in a file `.env`.
    pub secrets: bool,
}

/// The files of an export: the text by its path.
pub type Files = BTreeMap<String, String>;

/// What the caller must be allowed to do in the project and in each of its environments. A file with
/// a part missing would look complete and not be.
pub const NEEDS: [&str; 5] =
    ["environments.read", "services.read", "databases.read", "env_vars.read", "domains.read"];

/// Exports these environments, which belong to one project and are not in the bin. Previews are
/// left out, because they can hold a stranger's code. The caller checks `NEEDS`.
pub async fn export(cx: &Cx, places: &[Place], including: Including) -> Result<Files> {
    let known = Known::find(cx, places).await?;
    let mut files = Files::new();
    let mut read_me = READ_ME.replace("{values}", if including.secrets { FILLED } else { EMPTY });
    let mut folders = BTreeSet::new();
    // Counted across all environments, so that they can run side by side.
    let mut next_port = FIRST_PORT;
    for place in places {
        if place.environment.kind == EnvironmentKind::Preview {
            continue;
        }
        let folder = slug(&place.environment.name, |name| folders.contains(name));
        folders.insert(folder.clone());
        let mut writer = Writer::new(cx, &known, place, next_port);
        writer.including = including;
        let services = services_of(cx.db.read(), &place.environment).await?;
        writer.slugs = services.iter().map(|service| service.slug.clone()).collect();
        for service in services {
            writer.service(service).await?;
        }
        next_port = writer.next_port;
        let _ = write!(read_me, "\n## {folder}\n\n{}", writer.about);
        if writer.services.is_empty() {
            read_me.push_str("- Nothing in it can run, so it has no folder.\n");
            continue;
        }
        let project = format!("{}-{folder}", place.project.slug);
        files.insert(format!("{folder}/.env.example"), writer.env_example.clone());
        if including.secrets {
            files.insert(format!("{folder}/.env"), std::mem::take(&mut writer.env));
        }
        for (path, text) in std::mem::take(&mut writer.files) {
            files.insert(format!("{folder}/{path}"), text);
        }
        files.insert(format!("{folder}/compose.yaml"), writer.compose(&project));
    }
    files.insert("README.md".to_owned(), read_me);
    Ok(files)
}

const READ_ME: &str = "\
# How to run this project without Podnest

You need Docker with Docker Compose. Each environment has a folder. In that folder:

1. {values}
2. Copy the images of the apps to this computer, if it is not the server they were built on. Each
   app below has the command for it. Do this before you delete the app or its server.
3. Run `docker compose up -d`.

Good to know:

- The databases start empty. Download a backup of each one from Podnest and load it.
- The apps answer only on this computer (127.0.0.1). To open them to the internet, put a web server
  with HTTPS in front, such as Caddy. The login gate, passwords for visitors, IP rules, headers,
  redirects and cron jobs of Podnest are not in this export.
- The compose files have the start commands, and the values of env vars that are not marked as
  secret. One that holds a secret Podnest knows is in `.env` instead. It cannot know a password that
  is only typed into a start command or a file of a Compose project, so read the files before you
  share them.
";

const EMPTY: &str = "\
Copy `.env.example` to `.env` and fill in the values. Podnest puts no secret in an export, unless a
   person asks for them.";
const FILLED: &str = "\
The file `.env` has all passwords and other secrets in it. Keep it private, and never put it in Git.";

async fn services_of(
    db: &impl ConnectionTrait,
    environment: &environments::Model,
) -> Result<Vec<services::Model>> {
    Ok(services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&environment.id))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Id)
        .all(db)
        .await?)
}

/// Collects the files of one environment.
struct Writer<'a> {
    cx: &'a Cx,
    known: &'a Known,
    place: &'a Place,
    services: Vec<(String, Yaml)>,
    volumes: Vec<(String, Yaml)>,
    networks: Vec<(String, Yaml)>,
    /// Files with a value from `.env` in them, or that are programs.
    configs: BTreeMap<String, Yaml>,
    /// The names in `configs`, by the path of the file.
    config_names: BTreeMap<String, String>,
    /// Files next to the Compose file.
    files: Files,
    env_example: String,
    /// The same with the values. Empty if nobody asked for them.
    env: String,
    including: Including,
    /// The names of everything in the environment.
    slugs: BTreeSet<String>,
    /// The lines of the README.
    about: String,
    /// The names in `.env`, by what they stand for.
    names: HashMap<String, String>,
    next_port: u16,
}

impl<'a> Writer<'a> {
    fn new(cx: &'a Cx, known: &'a Known, place: &'a Place, next_port: u16) -> Self {
        Self {
            cx,
            known,
            place,
            services: Vec::new(),
            volumes: Vec::new(),
            networks: Vec::new(),
            configs: BTreeMap::new(),
            config_names: BTreeMap::new(),
            files: Files::new(),
            env: String::new(),
            including: Including::default(),
            slugs: BTreeSet::new(),
            env_example: "# Copy this file to .env and fill in the values. Put a value between \
                          single quotes if it has\n# a space, #, $ or a quote in it.\n"
                .to_owned(),
            about: String::new(),
            names: HashMap::new(),
            next_port,
        }
    }

    fn compose(self, project: &str) -> String {
        let mut all = vec![("name".to_owned(), Yaml::text(project))];
        all.push(("services".to_owned(), Yaml::Map(self.services)));
        if !self.volumes.is_empty() {
            all.push(("volumes".to_owned(), Yaml::Map(self.volumes)));
        }
        if !self.networks.is_empty() {
            all.push(("networks".to_owned(), Yaml::Map(self.networks)));
        }
        if !self.configs.is_empty() {
            all.push(("configs".to_owned(), Yaml::Map(self.configs.into_iter().collect())));
        }
        yaml::write(&Yaml::Map(all))
    }

    async fn service(&mut self, service: services::Model) -> Result<()> {
        match service.kind {
            ServiceKind::App => self.app(service).await,
            ServiceKind::Database => self.database(service).await,
            ServiceKind::Compose | ServiceKind::Template if self.including.stacks => {
                self.stack(service).await
            }
            ServiceKind::Compose | ServiceKind::Template => {
                self.skip(&service, "it is a Compose project, and nobody asked for those");
                Ok(())
            }
        }
    }

    fn skip(&mut self, service: &services::Model, why: &str) {
        let _ = writeln!(self.about, "- `{}` is not in the export: {why}.", service.slug);
    }

    async fn live(&self, service: &services::Model) -> Result<Option<deploys::Model>> {
        let Some(id) = &service.live_deploy_id else { return Ok(None) };
        Ok(deploys::Entity::find_by_id(id).one(self.cx.db.read()).await?)
    }

    fn next_port(&mut self) -> u16 {
        let port = self.next_port;
        self.next_port = port.saturating_add(1);
        port
    }

    /// An image that Podnest built.
    fn own_image(&mut self, entries: &mut Vec<(String, Yaml)>, image: &str, name: &str) {
        entries.push(("pull_policy".to_owned(), Yaml::Plain("never".to_owned())));
        let _ = writeln!(
            self.about,
            "  - Its image: `docker save {image} | gzip > {name}.tar.gz` on the server, then \
             `docker load -i {name}.tar.gz` here"
        );
    }

    async fn app(&mut self, service: services::Model) -> Result<()> {
        let live = self.live(&service).await?;
        let Some((image, live)) = live.and_then(|live| Some((live.image.clone()?, live))) else {
            self.skip(&service, "it has no live version yet");
            return Ok(());
        };
        let settings = AppSettings::read(&live.settings.0)?;
        // The engine saves the real port with each deploy.
        let inside = settings.port.unwrap_or(APP_PORT);
        let outside = (settings.reach == Reach::Public).then(|| self.next_port());

        let _ = match (outside, settings.reach) {
            (Some(outside), _) => {
                writeln!(self.about, "- `{}` answers on http://127.0.0.1:{outside}", service.slug)
            }
            (None, Reach::Nobody) => writeln!(self.about, "- `{}` opens no port", service.slug),
            _ => writeln!(
                self.about,
                "- `{0}` answers only the other services here, on http://{0}:{inside}",
                service.slug
            ),
        };
        let mut entries = vec![("image".to_owned(), Yaml::text(plain(&image)))];
        if image.starts_with(OWN_IMAGES) {
            self.own_image(&mut entries, &image, &service.slug);
        }
        self.about_code(&service, &live).await?;
        self.about_domains(&service).await?;
        if let Some(command) = &settings.before_live_command {
            let command = self.shown(command).replace('\n', "; ");
            let _ = writeln!(
                self.about,
                "  - Podnest runs this in each new version before it goes live. Here you have to, \
                 in the shell of `docker compose run --rm --entrypoint sh {}`: `{command}`",
                service.slug
            );
        }
        if let Some(command) = &settings.after_live_command {
            let command = self.shown(command).replace('\n', "; ");
            let _ = writeln!(
                self.about,
                "  - Podnest runs this in each new version after it went live. Here you have to, in \
                 the shell of `docker compose exec {} sh`: `{command}`",
                service.slug
            );
        }
        if let Some(command) = &settings.start_command {
            entries.push(("entrypoint".to_owned(), Yaml::texts(["/bin/sh", "-c"])));
            let command = &start_line(command);
            let command = if self.known.is_in(command) {
                let id = format!("start command of {}", service.id);
                let about = format!(
                    "The start command of {}. It has a secret in it. Copy it from the settings",
                    service.slug
                );
                self.asked(
                    &id,
                    &format!("{}_START_COMMAND", prefix(&service.slug)),
                    &about,
                    &Secret::from(&**command),
                )
            } else {
                plain(command)
            };
            entries.push(("command".to_owned(), Yaml::texts([command])));
        }
        if let Some(arguments) = settings.arguments() {
            let mut texts = Vec::new();
            for (at, argument) in arguments.iter().enumerate() {
                texts.push(if self.known.is_in(argument) {
                    let at = at + 1;
                    self.asked(
                        &format!("argument {at} of {}", service.id),
                        &format!("{}_ARGUMENT_{at}", prefix(&service.slug)),
                        &format!(
                            "Argument {at} that {} starts with. It has a secret in it. Copy it from \
                             the settings",
                            service.slug
                        ),
                        &Secret::from(&**argument),
                    )
                } else {
                    plain(argument)
                });
            }
            entries.push(("command".to_owned(), Yaml::texts(texts)));
        }
        let mut env = self.env_of(&service).await?;
        env.retain(|(name, _)| name != "PORT");
        if settings.reach != Reach::Nobody {
            env.push(("PORT".to_owned(), Yaml::text(inside.to_string())));
        }
        entries.push(("environment".to_owned(), Yaml::Map(env)));
        let mut ports: Vec<_> =
            outside.map(|outside| format!("127.0.0.1:{outside}:{inside}")).into_iter().collect();
        ports.extend(self.open_ports(&service).await?);
        if !ports.is_empty() {
            entries.push(("ports".to_owned(), Yaml::texts(ports)));
        }
        self.storage(&service, &mut entries).await?;
        entries.extend(limits(settings.memory_mb, settings.cpu_milli));
        entries.extend(protection(&settings.docker.extras().drop_rights));
        entries.extend(docker::options(&settings.docker));
        entries.push(restart());
        self.services.push((service.slug, Yaml::Map(entries)));
        Ok(())
    }

    async fn about_code(&mut self, service: &services::Model, live: &deploys::Model) -> Result<()> {
        let source = SourceSpec::find(self.cx.db.read(), &service.id).await?;
        if live.settings.0["dockerfile"].is_string() {
            let _ = writeln!(self.about, "  - Its code: a pasted Dockerfile, in its settings");
        }
        if let (Some(repo), Some(commit)) =
            (source.and_then(|source| source.repo), &live.commit_sha)
        {
            let repo = self.shown(&without_password(&repo));
            let _ = writeln!(self.about, "  - Its code: `{repo}`, commit `{commit}`");
        }
        Ok(())
    }

    async fn about_domains(&mut self, service: &services::Model) -> Result<()> {
        let rows = domains::Entity::find()
            .filter(domains::Column::ServiceId.eq(&service.id))
            .order_by_asc(domains::Column::Id)
            .all(self.cx.db.read())
            .await?;
        for row in rows {
            let address = self.shown(&format!("{}{}", row.host, row.path));
            let _ = writeln!(self.about, "  - Its address was `{address}`");
        }
        Ok(())
    }

    /// The env vars that a service gets, by name.
    async fn vars_of(&self, service: &services::Model) -> Result<BTreeMap<String, Var>> {
        let found = Found { service: service.clone(), place: self.place.clone() };
        let mut vars = BTreeMap::new();
        // Later ones win.
        for (scope_type, scope_id) in scopes(&found) {
            let rows = env_vars::Entity::find()
                .filter(env_vars::Column::ScopeType.eq(scope_type))
                .filter(env_vars::Column::ScopeId.eq(scope_id))
                .all(self.cx.db.read())
                .await?;
            for row in rows {
                // One from a secret store or a database stays empty, like all secrets that are left
                // out.
                let value = open(self.cx, &row)?;
                let secret = row.secret || value.is_none();
                let value = value.unwrap_or_else(|| "".into());
                let var = Var { id: row.id, scope: scope_type, secret, value };
                vars.insert(row.name, var);
            }
        }
        Ok(vars)
    }

    /// The env vars of an app, where secret ones refer to `.env`.
    async fn env_of(&mut self, service: &services::Model) -> Result<Vec<(String, Yaml)>> {
        let vars = self.vars_of(service).await?.into_iter();
        let text = |(name, var): (String, Var)| {
            let value = var.value.expose();
            let value = if var.secret || self.known.is_in(value) {
                self.ask_var(service, &name, &var)
            } else {
                plain(value)
            };
            (name, Yaml::text(value))
        };
        Ok(vars.map(text).collect())
    }

    fn ask_var(&mut self, service: &services::Model, name: &str, var: &Var) -> String {
        // Services that share an env var share its line too.
        let start = match var.scope {
            ScopeType::Service => prefix(&service.slug),
            _ => "SHARED".to_owned(),
        };
        let why = if var.secret { "" } else { ". It has a secret in it" };
        let about = format!("{name} of {}{why}", service.slug);
        // Compose reads `-` in `${...}` as the start of a default value.
        let key = name.replace(['.', '-'], "_");
        self.asked(&var.id, &format!("{start}_{key}"), &about, &var.value)
    }

    /// Asks for a value in `.env`, once for each ID, and returns what stands for it.
    fn asked(&mut self, id: &str, wanted: &str, about: &str, value: &Secret) -> String {
        let known = self.names.contains_key(id);
        let key = self.name(id, wanted);
        if !known {
            let _ = writeln!(self.env_example, "\n# {about}\n{key}=");
            if self.including.secrets {
                let _ = writeln!(self.env, "{key}={}", in_env_file(value));
            }
        }
        format!("${{{key}?Fill in {key} in .env}}")
    }

    /// For the README, which cannot ask for a value.
    fn shown(&self, text: &str) -> String {
        if self.known.is_in(text) { "left out, it has a secret in it".into() } else { text.into() }
    }

    /// A name for `.env` that nothing else has.
    fn name(&mut self, id: &str, wanted: &str) -> String {
        if let Some(name) = self.names.get(id) {
            return name.clone();
        }
        let taken = |name: &String| self.names.values().any(|other| other == name);
        let mut name = wanted.to_owned();
        for number in 2.. {
            if !taken(&name) {
                break;
            }
            name = format!("{wanted}_{number}");
        }
        self.names.insert(id.to_owned(), name.clone());
        name
    }

    async fn database(&mut self, service: services::Model) -> Result<()> {
        let row = database_rows::Entity::find()
            .filter(database_rows::Column::ServiceId.eq(&service.id))
            .one(self.cx.db.read())
            .await?;
        let row = row.ok_or_else(|| Error::not_found("database"))?;
        let engine =
            podnest_integrations::open::<dyn DatabaseEngine>(&row.engine, Default::default())?;
        // The same word as in the address that the dashboard shows.
        let spec = database_area::spec(&service, &row, "", Secret::from("PASSWORD"), None)?;
        let Some(found) = databases::plain(&row.engine, &*engine, &spec)? else {
            self.skip(&service, "this kind of database cannot be exported yet");
            return Ok(());
        };
        let custom = database_area::Settings::read(&service)?.limits.image;
        let mut entries = vec![("image".to_owned(), Yaml::text(custom.unwrap_or(found.image)))];
        if !found.command.is_empty() {
            let words = found.command.iter().map(|word| plain(word));
            entries.push(("command".to_owned(), Yaml::texts(words)));
        }
        let password = match &row.password_sealed {
            Some(sealed) if self.including.secrets => {
                let place = database_area::password_place(&row.id);
                let password = self.cx.secrets.open(sealed.as_str(), &place)?;
                Secret::from(String::from_utf8(password).internal()?)
            }
            _ => Secret::from(""),
        };
        let mut has_password = false;
        let mut env = Vec::new();
        for (name, value) in found.env {
            let value = match value {
                databases::Value::Is(text) => Yaml::text(plain(&text)),
                databases::Value::Password => {
                    has_password = true;
                    let wanted = format!("{}_PASSWORD", prefix(&service.slug));
                    let address = engine.url(&spec);
                    let about = format!(
                        "The password of the database {}. Apps reach it at\n# {}",
                        service.slug,
                        address.expose()
                    );
                    let asked = self.asked(&service.id, &wanted, &about, &password);
                    // It must not be empty either.
                    Yaml::text(asked.replacen('?', ":?", 1))
                }
            };
            env.push((name.to_owned(), value));
        }
        entries.push(("environment".to_owned(), Yaml::Map(env)));
        let volume = format!("{}-data", service.slug);
        entries.push(("volumes".to_owned(), Yaml::texts([format!("{volume}:{}", found.data)])));
        entries.extend(limits(spec.memory_mb, spec.cpu_milli));
        entries.extend(protection(&[]));
        entries.push(restart());
        self.volumes.push((volume, Yaml::Map(Vec::new())));
        let _ = writeln!(
            self.about,
            "- `{}` is a database ({} {}) that apps reach on port {}",
            service.slug,
            row.engine,
            row.version,
            engine.port()
        );
        if !has_password {
            self.about.push_str(
                "  - It has no password here, so everything in this folder can use it. Do not open \
                 its port\n",
            );
        }
        self.services.push((service.slug, Yaml::Map(entries)));
        Ok(())
    }
}

/// `shop-db` becomes `APP_SHOP_DB`. Docker Compose prefers a variable of the person's own terminal to
/// the one in `.env`, so no name may be a usual one, such as `HOME` or `COMPOSE_FILE`.
fn prefix(slug: &str) -> String {
    format!("APP_{}", slug.to_ascii_uppercase().replace('-', "_"))
}

/// The address of a repo without what may be a password or token. The user of `ssh://` stays,
/// because it does not work without one.
fn without_password(repo: &str) -> String {
    let Ok(mut url) = Url::parse(repo) else {
        // `git@host:shop.git` has no password. In anything else it could be anywhere.
        let known = !repo.contains("://");
        return if known { repo } else { "left out, its address cannot be read" }.to_owned();
    };
    let is_ssh = url.scheme() == "ssh";
    if url.password().is_none() && url.query().is_none() && (is_ssh || url.username().is_empty()) {
        return repo.to_owned();
    }
    // Both only fail for an address without a host, which has neither.
    let _ = url.set_password(None);
    if !is_ssh {
        let _ = url.set_username("");
    }
    url.set_query(None);
    url.into()
}

/// An env var as it is now.
struct Var {
    id: String,
    scope: ScopeType,
    secret: bool,
    value: Secret,
}

impl Var {
    /// A secret stays the one of now, because apps share it. The rest is what the version ran with.
    fn at_that_time(self, value: Secret) -> Self {
        if self.secret { self } else { Self { value, ..self } }
    }
}

/// A value for `.env`, however odd it is.
fn in_env_file(value: &Secret) -> String {
    let mut out = String::from("\"");
    for c in value.expose().chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '"' | '\\' | '$' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out + "\""
}

fn limits(memory_mb: u64, cpu_milli: Option<u64>) -> Vec<(String, Yaml)> {
    let mut entries = vec![("mem_limit".to_owned(), Yaml::text(format!("{memory_mb}m")))];
    if let Some(cpu) = cpu_milli {
        let cores = format!("{}.{:03}", cpu / 1000, cpu % 1000);
        entries.push(("cpus".to_owned(), Yaml::text(cores)));
    }
    entries
}

/// The same as in Podnest. `drop` has more rights to take away.
fn protection(drop: &[String]) -> Vec<(String, Yaml)> {
    let usual = ["NET_RAW", "MKNOD"];
    let more = drop.iter().map(String::as_str).filter(|right| !usual.contains(right));
    let drop: Vec<_> = usual.into_iter().chain(more).collect();
    vec![
        ("security_opt".to_owned(), Yaml::texts(["no-new-privileges:true"])),
        ("cap_drop".to_owned(), Yaml::texts(drop)),
        ("pids_limit".to_owned(), Yaml::Plain(MOST_PROCESSES.to_string())),
    ]
}

fn restart() -> (String, Yaml) {
    ("restart".to_owned(), Yaml::Plain("unless-stopped".to_owned()))
}
