//! Turns a project into plain Docker Compose files that run without Podnest.
//!
//! There is one folder for each environment, with a `compose.yaml` and an `.env.example`. No file
//! holds a secret: a secret value is only named in `.env.example`, and its owner fills it in.

mod databases;
#[cfg(test)]
mod docker_tests;
#[cfg(test)]
mod tests;
mod yaml;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
};

use podnest_core::{Error, Result, Secret, slug};
use podnest_db::{
    entities::{databases as database_rows, deploys, domains, env_vars, environments, services},
    kinds::{EnvironmentKind, ScopeType, ServiceKind},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::databases::DatabaseEngine;

use self::yaml::{Yaml, plain};
use super::{
    databases as database_area,
    deploys::scopes,
    env_vars::open,
    environments::Place,
    services::{AppSettings, Found, SourceSpec},
};
use crate::Cx;

/// Images that Podnest built. They are only on its server, and nobody may offer another one under
/// the same name on Docker Hub.
const OWN_IMAGES: &str = "podnest-app/";
/// The first port that an app gets on the computer that runs the files.
const FIRST_PORT: u16 = 8080;
/// Where an app listens if its deploy does not say, as in `engine`.
const APP_PORT: u16 = 8080;

/// The files of an export: the text by its path.
pub type Files = BTreeMap<String, String>;

/// What the caller must be allowed to do in the project and in each of its environments. A file with
/// a part missing would look complete and not be.
pub const NEEDS: [&str; 5] =
    ["environments.read", "services.read", "databases.read", "env_vars.read", "domains.read"];

/// Exports these environments, which belong to one project and are not in the bin. Previews are
/// left out, because they can hold a stranger's code. The caller checks `NEEDS`.
pub async fn export(cx: &Cx, places: &[Place]) -> Result<Files> {
    let mut files = Files::new();
    let mut read_me = String::from(READ_ME);
    let mut folders = BTreeSet::new();
    // Counted across all environments, so that they can run side by side.
    let mut next_port = FIRST_PORT;
    for place in places {
        if place.environment.kind == EnvironmentKind::Preview {
            continue;
        }
        let folder = slug(&place.environment.name, |name| folders.contains(name));
        folders.insert(folder.clone());
        let mut writer = Writer::new(cx, place, next_port);
        let services = services_of(cx.db.read(), &place.environment).await?;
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
        files.insert(format!("{folder}/compose.yaml"), writer.compose(&project));
    }
    files.insert("README.md".to_owned(), read_me);
    Ok(files)
}

const READ_ME: &str = "\
# How to run this project without Podnest

You need Docker with Docker Compose. Each environment has a folder. In that folder:

1. Copy `.env.example` to `.env` and fill in the values. Podnest never puts a secret in an export.
2. Copy the images of the apps to this computer, if it is not the server they were built on. Each
   app below has the command for it. Do this before you delete the app or its server.
3. Run `docker compose up -d`.

Good to know:

- The databases start empty. Download a backup of each one from Podnest and load it.
- The apps answer only on this computer (127.0.0.1). To open them to the internet, put a web server
  with HTTPS in front, such as Caddy. The login gate, passwords for visitors, IP rules, headers,
  redirects and cron jobs of Podnest are not in this export.
- The compose files have the values of env vars that are not marked as secret.
";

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
    place: &'a Place,
    services: Vec<(String, Yaml)>,
    volumes: Vec<(String, Yaml)>,
    env_example: String,
    /// The lines of the README.
    about: String,
    /// The names in `.env`, by what they stand for.
    names: HashMap<String, String>,
    next_port: u16,
}

impl<'a> Writer<'a> {
    fn new(cx: &'a Cx, place: &'a Place, next_port: u16) -> Self {
        Self {
            cx,
            place,
            services: Vec::new(),
            volumes: Vec::new(),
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
        yaml::write(&Yaml::Map(all))
    }

    async fn service(&mut self, service: services::Model) -> Result<()> {
        match service.kind {
            ServiceKind::App => self.app(service).await,
            ServiceKind::Database => self.database(service).await,
            // Their files may have passwords in them, and nobody approves reading an export.
            ServiceKind::Compose | ServiceKind::Template => {
                self.skip(
                    &service,
                    "it has a Compose file of its own. Copy that from its settings",
                );
                Ok(())
            }
        }
    }

    fn skip(&mut self, service: &services::Model, why: &str) {
        let _ = writeln!(self.about, "- `{}` is not in the export: {why}.", service.slug);
    }

    async fn app(&mut self, service: services::Model) -> Result<()> {
        let db = self.cx.db.read();
        let live = match &service.live_deploy_id {
            Some(id) => deploys::Entity::find_by_id(id).one(db).await?,
            None => None,
        };
        let Some((image, live)) = live.and_then(|live| Some((live.image.clone()?, live))) else {
            self.skip(&service, "it has no live version yet");
            return Ok(());
        };
        let settings = AppSettings::read(&live.settings.0)?;
        // The engine saves the real port with each deploy.
        let inside = settings.port.unwrap_or(APP_PORT);
        let outside = self.next_port;
        self.next_port = self.next_port.saturating_add(1);

        let _ = writeln!(self.about, "- `{}` answers on http://127.0.0.1:{outside}", service.slug);
        let mut entries = vec![("image".to_owned(), Yaml::text(plain(&image)))];
        if image.starts_with(OWN_IMAGES) {
            entries.push(("pull_policy".to_owned(), Yaml::Plain("never".to_owned())));
            let _ = writeln!(
                self.about,
                "  - Its image: `docker save {image} | gzip > {slug}.tar.gz` on the server, then \
                 `docker load -i {slug}.tar.gz` here",
                slug = service.slug
            );
        }
        self.about_code(&service, &live).await?;
        self.about_domains(&service).await?;
        if let Some(command) = &settings.start_command {
            entries.push(("entrypoint".to_owned(), Yaml::texts(["/bin/sh", "-c"])));
            entries.push(("command".to_owned(), Yaml::texts([plain(command)])));
        }
        let mut env = self.env_of(&service).await?;
        env.retain(|(name, _)| name != "PORT");
        env.push(("PORT".to_owned(), Yaml::text(inside.to_string())));
        entries.push(("environment".to_owned(), Yaml::Map(env)));
        let port = format!("127.0.0.1:{outside}:{inside}");
        entries.push(("ports".to_owned(), Yaml::texts([port])));
        entries.extend(how_it_runs(settings.memory_mb, settings.cpu_milli));
        self.services.push((service.slug, Yaml::Map(entries)));
        Ok(())
    }

    async fn about_code(&mut self, service: &services::Model, live: &deploys::Model) -> Result<()> {
        let source = SourceSpec::find(self.cx.db.read(), &service.id).await?;
        if let (Some(repo), Some(commit)) =
            (source.and_then(|source| source.repo), &live.commit_sha)
        {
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
            let _ = writeln!(self.about, "  - Its address was `{}{}`", row.host, row.path);
        }
        Ok(())
    }

    /// The env vars of a service, where secret ones refer to `.env`.
    async fn env_of(&mut self, service: &services::Model) -> Result<Vec<(String, Yaml)>> {
        let found = Found { service: service.clone(), place: self.place.clone() };
        let mut vars = BTreeMap::new();
        // Later ones win.
        for (scope_type, scope_id) in scopes(&found) {
            let rows = env_vars::Entity::find()
                .filter(env_vars::Column::ScopeType.eq(scope_type))
                .filter(env_vars::Column::ScopeId.eq(scope_id))
                .all(self.cx.db.read())
                .await?;
            vars.extend(rows.into_iter().map(|row| (row.name.clone(), row)));
        }
        let mut env = Vec::new();
        for (name, var) in vars {
            let value = if var.secret {
                // Services that share an env var share its line too.
                let wanted = match var.scope_type {
                    ScopeType::Service => format!("{}_{name}", prefix(&service.slug)),
                    _ => name.clone(),
                };
                let known = self.names.contains_key(&var.id);
                let key = self.name(&var.id, &wanted);
                if !known {
                    let _ = writeln!(self.env_example, "\n# {name} of {}\n{key}=", service.slug);
                }
                Yaml::text(format!("${{{key}?Fill in {key} in .env}}"))
            } else {
                Yaml::text(plain(open(self.cx, &var)?.expose()))
            };
            env.push((name, value));
        }
        Ok(env)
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
        let spec = database_area::spec(&service, &row, "", Secret::from("PASSWORD"))?;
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
        let mut has_password = false;
        let mut env = Vec::new();
        for (name, value) in found.env {
            let value = match value {
                databases::Value::Is(text) => Yaml::text(plain(&text)),
                databases::Value::Password => {
                    has_password = true;
                    let wanted = format!("{}_PASSWORD", prefix(&service.slug));
                    let key = self.name(&service.id, &wanted);
                    let address = engine.url(&spec);
                    let _ = writeln!(
                        self.env_example,
                        "\n# The password of the database {}. Apps reach it at\n# {}\n{key}=",
                        service.slug,
                        address.expose()
                    );
                    Yaml::text(format!("${{{key}:?Fill in {key} in .env}}"))
                }
            };
            env.push((name.to_owned(), value));
        }
        entries.push(("environment".to_owned(), Yaml::Map(env)));
        let volume = format!("{}-data", service.slug);
        entries.push(("volumes".to_owned(), Yaml::texts([format!("{volume}:{}", found.data)])));
        entries.extend(how_it_runs(spec.memory_mb, spec.cpu_milli));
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

/// `shop-db` becomes `SHOP_DB`. A name in `.env` cannot start with a digit.
fn prefix(slug: &str) -> String {
    let name = slug.to_ascii_uppercase().replace('-', "_");
    if name.starts_with(|c: char| c.is_ascii_digit()) { format!("APP_{name}") } else { name }
}

fn how_it_runs(memory_mb: u64, cpu_milli: Option<u64>) -> Vec<(String, Yaml)> {
    let mut entries = vec![("mem_limit".to_owned(), Yaml::text(format!("{memory_mb}m")))];
    if let Some(cpu) = cpu_milli {
        let cores = format!("{}.{:03}", cpu / 1000, cpu % 1000);
        entries.push(("cpus".to_owned(), Yaml::text(cores)));
    }
    entries.push(("restart".to_owned(), Yaml::Plain("unless-stopped".to_owned())));
    entries
}
