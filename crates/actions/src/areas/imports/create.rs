//! Creates what was found, or acts it out for the preview.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{environments, projects, services},
    kinds::{EnvironmentKind, ScopeType, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    values::Json,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    FoundEnvironment, FoundProject, FoundRules, FoundService, FoundVar, MountKind, RunImport, What,
};
use crate::{
    Action, Cx,
    areas::{
        copies::Renamed,
        crons::{CreateCron, CronSpec},
        databases::{CreateDatabase, NewDatabase},
        env_vars::CreateEnvVar,
        environments::{CreateEnvironment, RenameEnvironment},
        gate,
        projects::CreateProject,
        services::{CreateService, SourceSpec},
        site_rules::ChangeSiteRules,
        teams::limits,
    },
};

const LONGEST_NAME: usize = 200;
/// The audit log keeps these forever.
const LONGEST_NOTE: usize = 500;
const MOST_NOTES: usize = 50;

#[derive(Default)]
pub struct Made {
    pub items: Vec<Item>,
    pub project_ids: Vec<String>,
}

/// One line of the preview, and of the record afterwards. It names env vars, but never shows what
/// is in them.
#[derive(Debug, Default, Serialize)]
pub struct Item {
    /// `project`, `environment`, `app`, `database`, `compose`, or what the importer calls it.
    pub kind: String,
    pub name: String,
    pub project: String,
    pub environment: Option<String>,
    pub state: State,
    /// The host name of a service inside its environment.
    pub address: Option<String>,
    pub source: Option<SourceSpec>,
    pub settings: BTreeMap<String, Value>,
    pub env_vars: Vec<String>,
    /// All of them and all of each command, because whoever approves this has to see what may run.
    /// Notes can be cut.
    pub scheduled_jobs: Vec<ShownJob>,
    /// Also whole, because it decides who gets in and what they get.
    pub site_rules: Option<ShownRules>,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ShownRules {
    pub allow_ips: Vec<String>,
    pub block_ips: Vec<String>,
    pub headers: BTreeMap<String, String>,
    /// How many bytes each page has. The page itself is among the hidden values.
    pub pages: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize)]
pub struct ShownJob {
    pub name: String,
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    New,
    LeftOut,
}

/// Without `cx` it only acts it out: it writes bare rows, so that every check sees what came before
/// it. The caller takes them back. Both ways must give the same items.
pub async fn all(run: &RunImport, tx: &WriteTx, cx: Option<&Cx>) -> Result<Made> {
    let mut walk = Walk { run, tx, cx, made: Made::default(), renamed: Renamed::default() };
    for project in &run.found.projects {
        walk.project(project).await?;
    }
    for item in &mut walk.made.items {
        shorten(&mut item.notes);
    }
    Ok(walk.made)
}

fn shorten(notes: &mut Vec<String>) {
    let more = notes.len().saturating_sub(MOST_NOTES);
    notes.truncate(MOST_NOTES);
    for note in &mut *notes {
        if let Some((end, _)) = note.char_indices().nth(LONGEST_NOTE) {
            note.truncate(end);
            note.push('…');
        }
    }
    if more > 0 {
        notes.push(format!("And {more} more like these."));
    }
}

struct Walk<'a> {
    run: &'a RunImport,
    tx: &'a WriteTx,
    cx: Option<&'a Cx>,
    made: Made,
    /// Only filled for [`Found::from_podnest`](super::Found).
    renamed: Renamed,
}

/// A service in another environment of the same project, which cannot be reached here.
struct Elsewhere<'a> {
    environment: usize,
    address: &'a str,
    name: &'a str,
}

impl Walk<'_> {
    async fn project(&mut self, found: &FoundProject) -> Result<()> {
        let name = tidy(&found.name);
        let id = self.make_project(&name).await?;
        self.made.project_ids.push(id.clone());
        let item = Item {
            kind: "project".to_owned(),
            name: name.clone(),
            project: name.clone(),
            notes: found.notes.clone(),
            ..Default::default()
        };
        let number = self.made.items.len();
        self.made.items.push(item);

        let all = &found.environments;
        let elsewhere: Vec<_> = all
            .iter()
            .enumerate()
            .flat_map(|(environment, found)| {
                found.services.iter().filter_map(move |service| {
                    let address = service.old_address.as_deref()?;
                    Some(Elsewhere { environment, address, name: &service.name })
                })
            })
            .collect();
        let production = all.iter().position(|environment| environment.production).unwrap_or(0);
        // The production environment comes first, because a new project already has one. After it
        // got its new name, another one may be called "production".
        let mut order: Vec<_> = all.iter().enumerate().collect();
        order.sort_by_key(|(number, _)| *number != production);
        let mut taken = BTreeSet::new();
        for (number, environment) in order {
            let own_name = free_name(&tidy(&environment.name), &mut taken);
            let others: Vec<_> =
                elsewhere.iter().filter(|other| other.environment != number).collect();
            let environment_id =
                self.make_environment(&id, &own_name, number == production).await?;
            let place = Place { id: environment_id, name: own_name, project: name.clone() };
            self.environment(&place, environment, &others).await?;
        }
        self.vars_of_place(ScopeType::Project, &id, &found.env, number).await
    }

    /// The env vars of a project or an environment, after its services have their new addresses.
    async fn vars_of_place(
        &mut self,
        scope_type: ScopeType,
        id: &str,
        vars: &[FoundVar],
        number: usize,
    ) -> Result<()> {
        let mut item = std::mem::take(&mut self.made.items[number]);
        self.vars(scope_type, id, &self.with_new_addresses(vars), &mut item).await?;
        self.made.items[number] = item;
        Ok(())
    }

    fn with_new_addresses(&self, vars: &[FoundVar]) -> Vec<FoundVar> {
        let new = |var: &FoundVar| {
            let value = self.renamed.apply(&var.name, var.value.expose()).into();
            FoundVar { value, ..var.clone() }
        };
        vars.iter().map(new).collect()
    }

    async fn environment(
        &mut self,
        place: &Place,
        found: &FoundEnvironment,
        elsewhere: &[&Elsewhere<'_>],
    ) -> Result<()> {
        let item = Item { notes: found.notes.clone(), ..place.item("environment", &place.name) };
        let number = self.made.items.len();
        self.made.items.push(item);

        let mut made = Vec::new();
        for service in &found.services {
            made.push((service, self.service(place, service).await?));
        }
        // Only now does every service have its new address.
        let addresses: HashMap<_, _> = made
            .iter()
            .filter_map(|(found, (_, item))| {
                Some((found.old_address.clone()?, item.address.clone()?))
            })
            .collect();
        if self.run.found.from_podnest {
            for (old, new) in &addresses {
                self.renamed.add(old, new);
            }
        }
        for (found, (id, mut item)) in made {
            if let (Some(id), true) = (&id, self.run.found.from_podnest) {
                let vars = self.with_new_addresses(&found.env);
                self.vars(ScopeType::Service, id, &vars, &mut item).await?;
            } else if let Some(id) = id {
                let vars: Vec<_> = found
                    .env
                    .iter()
                    .map(|var| {
                        let value = rename_hosts(var.value.expose(), |host| {
                            addresses.get(host).map(String::as_str)
                        });
                        FoundVar { value: value.into(), ..var.clone() }
                    })
                    .collect();
                note_elsewhere(&vars, elsewhere, &mut item.notes);
                self.vars(ScopeType::Service, &id, &vars, &mut item).await?;
            }
            self.made.items.push(item);
        }
        self.vars_of_place(ScopeType::Environment, &place.id, &found.env, number).await
    }

    /// Gives no ID if Podnest refuses it. The item then says why.
    async fn service(
        &mut self,
        place: &Place,
        found: &FoundService,
    ) -> Result<(Option<String>, Item)> {
        let name = tidy(&found.name);
        let mut item = Item { notes: found.notes.clone(), ..place.item("", &name) };
        let made = match &found.what {
            What::App { source, settings, auto_deploy } => {
                item.kind = "app".to_owned();
                item.source = source.clone();
                item.settings = settings.clone();
                let mut create = CreateService::new(&place.id, ServiceKind::App, &name);
                create.server_id = self.run.server_id.clone();
                create.source = source.clone();
                create.settings = settings.clone();
                let made = self.make_service(place, &name, ServiceKind::App, create).await?;
                if let (Ok((id, _)), false) = (&made, auto_deploy) {
                    self.pause(id).await?;
                    item.notes.push(
                        "A push did not deploy it there, so automatic deploys are paused here too."
                            .to_owned(),
                    );
                }
                made
            }
            What::Database { engine, version, username, database_name, password, limits } => {
                item.kind = "database".to_owned();
                item.settings = BTreeMap::from([
                    ("engine".to_owned(), json!(engine)),
                    ("version".to_owned(), json!(version)),
                    ("image".to_owned(), json!(limits.image)),
                ]);
                let create = CreateDatabase::new(NewDatabase {
                    environment_id: place.id.clone(),
                    server_id: self.run.server_id.clone(),
                    name: name.clone(),
                    engine: engine.clone(),
                    version: version.clone(),
                    username: username.clone(),
                    database_name: database_name.clone(),
                    password: Some(password.clone()),
                    limits: limits.clone(),
                })?;
                self.make_service(place, &name, ServiceKind::Database, create).await?
            }
            What::Compose { .. } => {
                item.kind = "compose".to_owned();
                Err("Podnest cannot bring over Docker Compose stacks yet.".to_owned())
            }
            What::LeftOut { kind, reason } => {
                item.kind = kind.clone();
                Err(reason.clone())
            }
        };
        match made {
            Ok((id, address)) => {
                item.address = Some(address);
                item.notes.extend(around(found));
                if found.protected && matches!(found.what, What::App { .. }) {
                    gate::save(self.tx, &id, true).await?;
                    item.notes.push(
                        "It was protected there, so its login gate is on: only people of this team \
                         can open it."
                            .to_owned(),
                    );
                }
                self.rules(&id, &found.rules, &mut item).await?;
                self.crons(&id, &found.crons, &mut item).await?;
                Ok((Some(id), item))
            }
            Err(reason) => {
                item.state = State::LeftOut;
                // Perhaps refused for a secret in them, and the audit log keeps this forever.
                item.source = None;
                item.settings = BTreeMap::new();
                item.notes.insert(0, reason);
                Ok((None, item))
            }
        }
    }

    /// Gives the ID and the address, or why Podnest refuses it.
    async fn make_service<A: Action>(
        &self,
        place: &Place,
        name: &str,
        kind: ServiceKind,
        create: A,
    ) -> Result<Result<(String, String), String>> {
        let shown = match create.preview(self.tx).await {
            Ok(change) => change.after,
            Err(error) => return Ok(Err(refusal(error)?)),
        };
        // Nobody asks for these here, so whoever adds one also has to name it in `RunImport`.
        let declared = self.run.permissions();
        for (need, _) in create.needs(self.tx).await? {
            if !declared.contains(&need.as_str()) {
                return Ok(Err(format!("It needs the permission {need}. Add it by hand.")));
            }
        }
        // Databases call it by what it is for people.
        let address = shown["slug"].as_str().or(shown["address"].as_str()).unwrap_or_default();
        if let Some(cx) = self.cx {
            create.apply(cx, self.tx).await?;
            let row = services::Entity::find().filter(services::Column::Slug.eq(address));
            let row = row.one(&**self.tx).await?.ok_or_else(|| Error::not_found("service"))?;
            limits::hold(self.tx, &place.id, Some(&row.id)).await?;
            return Ok(Ok((row.id, row.slug)));
        }
        let id = new_id("svc");
        let settings = match &shown["settings"] {
            Value::Null => json!({
                "memory_mb": shown["memory_mb"],
                "cpu_milli": shown["cpu_milli"],
            }),
            settings => settings.clone(),
        };
        services::Entity::insert(services::ActiveModel {
            id: Set(id.clone()),
            environment_id: Set(place.id.clone()),
            server_id: Set(self.run.server_id.clone()),
            kind: Set(kind),
            name: Set(name.to_owned()),
            slug: Set(address.to_owned()),
            settings: Set(Json(settings)),
            ..Default::default()
        })
        .exec_without_returning(&**self.tx)
        .await?;
        limits::hold(self.tx, &place.id, Some(&id)).await?;
        Ok(Ok((id, address.to_owned())))
    }

    async fn make_project(&self, name: &str) -> Result<String> {
        let create = CreateProject::new(&self.run.team_id, name);
        let shown = create.preview(self.tx).await?.after;
        if let Some(cx) = self.cx {
            return Ok(create.apply(cx, self.tx).await?.0.id);
        }
        let id = new_id("prj");
        projects::Entity::insert(projects::ActiveModel {
            id: Set(id.clone()),
            team_id: Set(self.run.team_id.clone()),
            name: Set(name.to_owned()),
            slug: Set(shown["slug"].as_str().unwrap_or_default().to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&**self.tx)
        .await?;
        Ok(id)
    }

    async fn make_environment(
        &self,
        project_id: &str,
        name: &str,
        production: bool,
    ) -> Result<String> {
        if let Some(cx) = self.cx {
            if !production {
                let create = CreateEnvironment::new(project_id, name);
                create.preview(self.tx).await?;
                return Ok(create.apply(cx, self.tx).await?.0.id);
            }
            let row = environments::Entity::find()
                .filter(environments::Column::ProjectId.eq(project_id))
                .one(&**self.tx)
                .await?
                .ok_or_else(|| Error::not_found("environment"))?;
            if row.name != name {
                let rename = RenameEnvironment { id: row.id.clone(), name: name.to_owned() };
                rename.apply(cx, self.tx).await?;
            }
            return Ok(row.id);
        }
        let id = new_id("env");
        environments::Entity::insert(environments::ActiveModel {
            id: Set(id.clone()),
            project_id: Set(project_id.to_owned()),
            name: Set(name.to_owned()),
            kind: Set(EnvironmentKind::Standard),
            ..Default::default()
        })
        .exec_without_returning(&**self.tx)
        .await?;
        Ok(id)
    }

    /// Adds the names of the ones that were saved to the item, and a note for each other one.
    async fn vars(
        &self,
        scope_type: ScopeType,
        scope_id: &str,
        vars: &[FoundVar],
        item: &mut Item,
    ) -> Result<()> {
        let mut seen = BTreeSet::new();
        for var in vars {
            let mut create = CreateEnvVar::new(scope_type, scope_id, &var.name, var.value.clone());
            create.secret = var.secret;
            create.build_time = var.build_time;
            let refused = match create.preview(self.tx).await {
                Ok(_) if seen.insert(&var.name) => None,
                Ok(_) => Some("It is there twice.".to_owned()),
                Err(error) => Some(refusal(error)?),
            };
            if let Some(reason) = refused {
                let name: String = var.name.chars().take(LONGEST_NAME).collect();
                item.notes.push(format!("The env var {name} is left out. {reason}"));
                continue;
            }
            if let Some(cx) = self.cx {
                create.apply(cx, self.tx).await?;
            }
            item.env_vars.push(var.name.clone());
        }
        Ok(())
    }

    async fn crons(&self, service_id: &str, crons: &[CronSpec], item: &mut Item) -> Result<()> {
        for cron in crons {
            let spec = CronSpec { enabled: false, ..cron.clone() };
            let shown = ShownJob {
                name: spec.name.clone(),
                schedule: spec.schedule.clone(),
                time_zone: spec.time_zone.clone(),
                command: spec.command.clone(),
            };
            let create = CreateCron::new(service_id, spec);
            if let Err(error) = create.preview(self.tx).await {
                let name: String = shown.name.chars().take(LONGEST_NAME).collect();
                let reason = refusal(error)?;
                item.notes.push(format!("Its scheduled job {name} is left out. {reason}"));
                continue;
            }
            if let Some(cx) = self.cx {
                create.apply(cx, self.tx).await?;
            }
            item.scheduled_jobs.push(shown);
        }
        if !item.scheduled_jobs.is_empty() {
            item.notes.push("Its scheduled jobs are switched off here.".to_owned());
        }
        Ok(())
    }

    async fn rules(&self, service_id: &str, rules: &FoundRules, item: &mut Item) -> Result<()> {
        if *rules == FoundRules::default() {
            return Ok(());
        }
        let FoundRules { pages, allow_ips, block_ips, headers } = rules.clone();
        let shown = ShownRules {
            allow_ips: allow_ips.clone(),
            block_ips: block_ips.clone(),
            headers: headers.clone(),
            pages: pages.iter().map(|(status, page)| (status.clone(), page.len())).collect(),
        };
        let change = ChangeSiteRules {
            pages: Some(pages),
            allow_ips: Some(allow_ips),
            block_ips: Some(block_ips),
            headers: Some(headers),
            ..ChangeSiteRules::new(service_id)
        };
        if let Err(error) = change.preview(self.tx).await {
            gate::save(self.tx, service_id, true).await?;
            item.notes.push(format!(
                "Its rules for visitors are left out. {} So its login gate is on: only people of \
                 this team can open it.",
                refusal(error)?
            ));
            return Ok(());
        }
        if let Some(cx) = self.cx {
            change.apply(cx, self.tx).await?;
        }
        item.site_rules = Some(shown);
        Ok(())
    }

    async fn pause(&self, service_id: &str) -> Result<()> {
        let Some(cx) = self.cx else { return Ok(()) };
        services::Entity::update_many()
            .col_expr(services::Column::AutoDeployPausedAt, Expr::value(cx.clock.now_ms()))
            .filter(services::Column::Id.eq(service_id))
            .exec(&**self.tx)
            .await?;
        Ok(())
    }
}

/// An environment that was made.
struct Place {
    id: String,
    name: String,
    project: String,
}

impl Place {
    fn item(&self, kind: &str, name: &str) -> Item {
        Item {
            kind: kind.to_owned(),
            name: name.to_owned(),
            project: self.project.clone(),
            environment: Some(self.name.clone()),
            ..Default::default()
        }
    }
}

/// What a person reads if one thing is refused. Real faults stop the whole import.
fn refusal(error: Error) -> Result<String> {
    match error {
        Error::Internal(_) => Err(error),
        error => Ok(error.public_message()),
    }
}

/// What the service had around it that Podnest cannot create here yet.
fn around(found: &FoundService) -> Vec<String> {
    let mut notes = Vec::new();
    for domain in &found.domains {
        let mut text = format!("Its address {}", domain.host);
        if domain.path != "/" {
            text += &domain.path;
        }
        if let Some(service) = &domain.service {
            text += &format!(" for {service}");
        }
        if let Some(port) = domain.port {
            text += &format!(" (port {port})");
        }
        text += " is not added, because it still leads to the old server. Add it under Domains.";
        notes.push(text);
    }
    for mount in &found.mounts {
        let path = &mount.path;
        notes.push(match &mount.what {
            MountKind::Volume { name } => {
                format!("Its storage {name} at {path} is not brought over, nor what is in it.")
            }
            MountKind::File { .. } => format!("The file {path} is not brought over."),
            MountKind::Folder { host_path } => format!(
                "The folder {host_path} of the old server, which it had at {path}, is not brought \
                 over."
            ),
        });
    }
    notes
}

fn note_elsewhere(vars: &[FoundVar], elsewhere: &[&Elsewhere<'_>], notes: &mut Vec<String>) {
    for var in vars {
        let mut hit = BTreeSet::new();
        rename_hosts(var.value.expose(), |host| {
            hit.extend(elsewhere.iter().filter(|other| other.address == host).map(|o| o.name));
            None
        });
        for name in hit {
            notes.push(format!(
                "Its env var {} names {name}, which is in another environment. Environments cannot \
                 reach each other here, so it needs a new value.",
                var.name
            ));
        }
    }
}

/// Replaces whole host names inside a text, so `db` is not found in `my-db` or `db.example.com`.
fn rename_hosts<'a>(text: &str, mut new: impl FnMut(&str) -> Option<&'a str>) -> String {
    let part = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(|c| !part(c)).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        // A dot at the end belongs to the sentence, or to a complete host name.
        let host = word.trim_end_matches('.');
        result += new(host).unwrap_or(host);
        result += &word[host.len()..];
        let next = after.find(part).unwrap_or(after.len());
        result += &after[..next];
        rest = &after[next..];
    }
    result
}

/// A name that Podnest takes. Other platforms allow more.
fn tidy(name: &str) -> String {
    let plain: String = name.chars().filter(|c| !c.is_control()).collect();
    let short: String = plain.trim().chars().take(LONGEST_NAME).collect();
    if short.is_empty() { "Unnamed".to_owned() } else { short.trim_end().to_owned() }
}

/// Environments of one project need different names.
fn free_name(name: &str, taken: &mut BTreeSet<String>) -> String {
    let mut free = name.to_owned();
    let mut number = 2;
    while !taken.insert(free.to_lowercase()) {
        let start: String = name.chars().take(LONGEST_NAME - 10).collect();
        free = format!("{start} {number}");
        number += 1;
    }
    free
}
