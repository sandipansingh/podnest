//! Creates what was found, or acts it out for the preview.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::{domains, environments, projects, services, volumes},
    kinds::{EnvironmentKind, ScopeType, ServiceKind, SourceKind, VolumeKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    values::Json,
};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    FoundDomain, FoundEnvironment, FoundMount, FoundProject, FoundRules, FoundService, FoundVar,
    MountKind, RunImport, What, asks_for_login,
};
use crate::{
    Action, Change, Cx,
    areas::{
        compose::{CreateCompose, Project, Stack, StackSettings, Web},
        copies::Renamed,
        crons::{CreateCron, CronSpec},
        databases::{CreateDatabase, NewDatabase},
        domains::{CreateDomain, WAITING, read_host},
        env_vars::CreateEnvVar,
        environments::{CreateEnvironment, RenameEnvironment},
        gate,
        projects::CreateProject,
        services::{CreateService, SourceSpec, copies, refused_dockerfile},
        site_rules::{Bots, ChangeSiteRules, Redirect},
        teams::limits,
        volumes::CreateVolume,
    },
};

const LONGEST_NAME: usize = 200;
/// The audit log keeps these forever.
const LONGEST_NOTE: usize = 500;
const MOST_NOTES: usize = 50;
const MOST_PAGES: usize = 100;
/// For each service and for all together. Every new one lets `engine` look up all of its service.
const MOST_DOMAINS: (usize, usize) = (50, 200);
const QUOTES: &str = "An env var puts something into the file that Podnest does not take as it is.";
const ELSEWHERE: &str =
    "which is in another environment. Environments cannot reach each other here";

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
    pub redirects: Vec<Redirect>,
    pub compress: bool,
    pub bots: Bots,
    pub searchable: bool,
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
    let (made, renamed) = (Made::default(), Renamed::default());
    let mut walk = Walk { run, tx, cx, made, domains: 0, renamed };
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
    /// How many were tried so far.
    domains: usize,
    /// Only filled for [`Found::from_podnest`](super::Found).
    renamed: Renamed,
}

/// The host names under which others reached a service, each with the part of a stack that it led
/// to.
type OldHosts = Vec<(String, Option<String>)>;

/// The name of the service behind each old host name.
type Names<'a> = HashMap<&'a str, &'a str>;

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
        let hosts: Vec<Vec<OldHosts>> = all
            .iter()
            .map(|environment| environment.services.iter().map(old_hosts).collect())
            .collect();
        let production = all.iter().position(|environment| environment.production).unwrap_or(0);
        // The production environment comes first, because a new project already has one. After it
        // got its new name, another one may be called "production".
        let mut order: Vec<_> = all.iter().enumerate().collect();
        order.sort_by_key(|(number, _)| *number != production);
        let mut taken = BTreeSet::new();
        for (number, environment) in order {
            let own_name = free_name(&tidy(&environment.name), &mut taken);
            // Those cannot be reached from this one.
            let elsewhere = (0..all.len())
                .filter(|other| *other != number)
                .flat_map(|other| names(&all[other].services, &hosts[other]))
                .collect();
            let environment_id =
                self.make_environment(&id, &own_name, number == production).await?;
            let place = Place { id: environment_id, name: own_name, project: name.clone() };
            self.environment(&place, environment, &hosts[number], &elsewhere).await?;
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
        hosts: &[OldHosts],
        elsewhere: &Names<'_>,
    ) -> Result<()> {
        let item = Item { notes: found.notes.clone(), ..place.item("environment", &place.name) };
        let number = self.made.items.len();
        self.made.items.push(item);

        // A stack is checked together with its env vars, so it comes last, when the others have
        // their new addresses.
        let is_stack = |service: &FoundService| matches!(service.what, What::Compose { .. });
        let mut order: Vec<_> = (0..found.services.len()).collect();
        order.sort_by_key(|number| is_stack(&found.services[*number]));
        let mut addresses = HashMap::new();
        let mut later: Names<'_> = names(&found.services, hosts).collect();
        let mut made: Vec<_> = found.services.iter().map(|_| None).collect();
        for number in order {
            let service = &found.services[number];
            for (old, _) in &hosts[number] {
                later.remove(old.as_str());
            }
            let known = Known { addresses: &addresses, elsewhere, later: &later };
            let (id, item) = self.service(place, service, &known).await?;
            if let Some(address) = &item.address {
                for (old, part) in &hosts[number] {
                    let part = part.as_ref().map(|part| format!("--{part}")).unwrap_or_default();
                    addresses.insert(old.clone(), format!("{address}{part}"));
                }
            }
            made[number] = Some((id, item));
        }
        if self.run.found.from_podnest {
            for (old, new) in &addresses {
                self.renamed.add(old, new);
            }
        }
        for (found, (id, mut item)) in found.services.iter().zip(made.into_iter().flatten()) {
            if let (Some(id), false) = (id, is_stack(found)) {
                let vars = if self.run.found.from_podnest {
                    self.with_new_addresses(&found.env)
                } else {
                    let vars = with_new_hosts(&found.env, &addresses);
                    note_hosts(&vars, elsewhere, ELSEWHERE, &mut item.notes);
                    vars
                };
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
        known: &Known<'_>,
    ) -> Result<(Option<String>, Item)> {
        let name = tidy(&found.name);
        let mut item = Item { notes: found.notes.clone(), ..place.item("", &name) };
        let made = match &found.what {
            What::App { source, settings, dockerfile, auto_deploy } => {
                item.kind = "app".to_owned();
                item.source = source.clone();
                item.settings = settings.clone();
                one_copy_with_files(&found.mounts, &mut item);
                let mut create = CreateService::new(&place.id, ServiceKind::App, &name);
                create.server_id = self.run.server_id.clone();
                create.source = source.clone();
                create.settings = item.settings.clone();
                match dockerfile.as_ref().map(|text| (text, refused_dockerfile(text))) {
                    None => {}
                    Some((text, None)) => {
                        create.dockerfile = Some(text.clone());
                        item.source = Some(SourceSpec::of(SourceKind::Inline));
                    }
                    Some((_, Some(reason))) => item.notes.push(format!(
                        "Its Dockerfile is not brought over. {reason} Choose its source before the \
                         first deploy."
                    )),
                }
                let made = self.make_service(place, &name, ServiceKind::App, create, None).await?;
                if let Ok(Saved { shown, .. }) = &made
                    && !shown["dockerfile"].is_null()
                {
                    // How long it is. The text itself is among the hidden values.
                    item.settings.insert("dockerfile".to_owned(), shown["dockerfile"].clone());
                }
                if let (Ok(made), false) = (&made, auto_deploy) {
                    self.pause(&made.id, &mut item).await?;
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
                self.make_service(place, &name, ServiceKind::Database, create, None).await?
            }
            What::Compose { stack, source, auto_deploy } => {
                item.kind = "compose".to_owned();
                item.source = source.clone();
                let made = self.stack(place, found, stack, known, &mut item).await?;
                if let (Ok(made), Some(_), false) = (&made, source, auto_deploy) {
                    self.pause(&made.id, &mut item).await?;
                }
                if source.is_some() && !found.protected {
                    item.notes.push(
                        "Its file is in Git, so nobody checked whether its labels kept strangers \
                         out. If they did, switch on its login gate before the first deploy."
                            .to_owned(),
                    );
                }
                made
            }
            What::LeftOut { kind, reason } => {
                item.kind = kind.clone();
                Err(reason.clone())
            }
        };
        match made {
            Ok(Saved { id, address, shown, .. }) => {
                item.address = Some(address);
                self.domains(&id, found, &shown, &mut item).await?;
                self.mounts(&id, found, &mut item).await?;
                let guarded = match &found.what {
                    What::Compose { stack, .. } => {
                        found.protected || asks_for_login(stack.compose.expose())
                    }
                    What::Database { .. } => false,
                    _ => found.protected,
                };
                if guarded {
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
                item.env_vars = Vec::new();
                item.notes.insert(0, reason);
                Ok((None, item))
            }
        }
    }

    /// A Compose file with its env vars. The checks are those for one that a person types in.
    async fn stack(
        &self,
        place: &Place,
        found: &FoundService,
        stack: &Stack,
        known: &Known<'_>,
        item: &mut Item,
    ) -> Result<Result<Saved, String>> {
        let mut vars = with_new_hosts(&found.env, known.addresses);
        let mut seen = BTreeSet::new();
        vars.retain(|var| {
            let new = CreateEnvVar::new(ScopeType::Service, "", &var.name, var.value.clone());
            let refused = match new.check() {
                Ok(()) if seen.insert(var.name.clone()) => return true,
                Ok(()) => "It is there twice.".to_owned(),
                Err(error) => error.public_message(),
            };
            item.notes.push(left_out(&var.name, &refused));
            false
        });
        let env = vars.iter().map(|var| (var.name.clone(), var.value.clone())).collect();
        let mut stack = Stack {
            env,
            // No import gives a project folders of the server, or opens its ports.
            server_folders: Vec::new(),
            open_ports: false,
            ..stack.clone()
        };
        let project = read_file(&stack);
        let mut pages = BTreeSet::new();
        stack.web.retain(|web| {
            let there = project.as_ref().is_none_or(|all| all.services.contains_key(&web.service));
            there && pages.len() < MOST_PAGES && pages.insert((web.service.clone(), web.port))
        });

        name_domains(&mut stack.web, self.first_domains(found));

        let mut bare = StackSettings { memory_mb: stack.memory_mb, ..Default::default() };
        bare.count(project.as_ref());
        let create = |env: BTreeMap<String, Secret>| {
            let stack = Stack { env, ..stack.clone() };
            let mut create = CreateCompose::new(&place.id, tidy(&found.name), stack);
            create.server_id = self.run.server_id.clone();
            create.source = item.source.clone();
            create
        };
        // Reasons, warnings and images can quote a part of a value, and the audit log keeps them
        // forever. So only what is also said without the values is repeated.
        let real = create(stack.env.clone());
        let name = real.name.clone();
        let made = self.make_service(place, &name, ServiceKind::Compose, real, Some(bare)).await?;
        let mut texts = match &made {
            Ok(saved) => saved.warnings.clone(),
            Err(reason) => vec![reason.clone()],
        };
        let mut images = Value::Null;
        let mut safe = BTreeSet::new();
        for number in [false, true] {
            // Reading a file is slow, so the second time is only for what the first cannot tell.
            if number && texts.iter().all(|text| safe.contains(text)) {
                break;
            }
            match create(without_values(&stack.env, number)).preview(self.tx).await {
                Ok(change) => {
                    safe.extend(change.warnings);
                    if !number {
                        images = change.after["images"].clone();
                    }
                }
                Err(error) => {
                    safe.insert(refusal(error)?);
                }
            }
        }
        for text in &mut texts {
            *text = if safe.contains(text) { without_hint(text) } else { QUOTES.to_owned() };
        }
        let mut saved = match made {
            Ok(saved) => saved,
            Err(_) => return Ok(Err(texts.concat())),
        };
        saved.shown["images"] = images;
        item.env_vars = vars.iter().map(|var| var.name.clone()).collect();
        for name in ["images", "files", "web"] {
            let shown = &saved.shown[name];
            if !shown.is_null() && !shown.as_array().is_some_and(Vec::is_empty) {
                item.settings.insert(name.to_owned(), shown.clone());
            }
        }
        item.notes.extend(BTreeSet::from_iter(texts));
        note_hosts(&vars, known.elsewhere, ELSEWHERE, &mut item.notes);
        note_hosts(&vars, known.later, "which has a new address here", &mut item.notes);
        if let Some(project) = project {
            stack.env = without_values(&stack.env, false);
            item.notes.extend(around_stack(&project, &stack, &saved.address));
        }
        Ok(Ok(saved))
    }

    /// Or why Podnest refuses it. `bare` is what the preview saves for the limits, if the answer of
    /// `create` does not say it.
    async fn make_service<A: Action>(
        &self,
        place: &Place,
        name: &str,
        kind: ServiceKind,
        create: A,
        bare: Option<StackSettings>,
    ) -> Result<Result<Saved, String>> {
        let Change { after: shown, warnings, .. } = match create.preview(self.tx).await {
            Ok(change) => change,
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
        let address = address.to_owned();
        if let Some(cx) = self.cx {
            create.apply(cx, self.tx).await?;
            let row = services::Entity::find().filter(services::Column::Slug.eq(&address));
            let row = row.one(&**self.tx).await?.ok_or_else(|| Error::not_found("service"))?;
            limits::hold(self.tx, &place.id, Some(&row.id)).await?;
            return Ok(Ok(Saved { id: row.id, address, shown, warnings }));
        }
        let id = new_id("svc");
        let settings = match (&bare, &shown["settings"]) {
            (Some(bare), _) => bare.to_json(),
            (None, Value::Null) => json!({
                "memory_mb": shown["memory_mb"],
                "cpu_milli": shown["cpu_milli"],
            }),
            (None, settings) => settings.clone(),
        };
        services::Entity::insert(services::ActiveModel {
            id: Set(id.clone()),
            environment_id: Set(place.id.clone()),
            server_id: Set(self.run.server_id.clone()),
            kind: Set(kind),
            name: Set(name.to_owned()),
            slug: Set(address.clone()),
            settings: Set(Json(settings)),
            ..Default::default()
        })
        .exec_without_returning(&**self.tx)
        .await?;
        limits::hold(self.tx, &place.id, Some(&id)).await?;
        Ok(Ok(Saved { id, address, shown, warnings }))
    }

    /// Visitors reach the new one only after `engine` saw that the name leads to this server.
    fn first_domains<'f>(&self, found: &'f FoundService) -> &'f [FoundDomain] {
        let most = MOST_DOMAINS.0.min(MOST_DOMAINS.1.saturating_sub(self.domains));
        &found.domains[..found.domains.len().min(most)]
    }

    async fn domains(
        &mut self,
        id: &str,
        found: &FoundService,
        made: &Value,
        item: &mut Item,
    ) -> Result<()> {
        let pages: Vec<Web> = serde_json::from_value(made["web"].clone()).unwrap_or_default();
        let is_stack = matches!(found.what, What::Compose { .. });
        let first = self.first_domains(found);
        self.domains += first.len();
        let more = found.domains.len() - first.len();
        if more > 0 {
            // At the top, because only so many notes are kept.
            let note = format!(
                "{more} of its addresses are not added. One import adds at most {} for each service \
                 and {} in all. Add the others under Domains.",
                MOST_DOMAINS.0, MOST_DOMAINS.1
            );
            item.notes.insert(0, note);
        }
        for domain in first {
            let (host, path) = (&domain.host, &domain.path);
            let shown = if path == "/" { host.clone() } else { format!("{host}{path}") };
            if is_stack && !leads_right(&pages, domain) {
                let part = domain.service.as_deref().unwrap_or_default();
                item.notes.push(format!(
                    "Its address {shown} is not added, because Podnest cannot tell which port of \
                     {part} it leads to. Choose the page in its settings, then add it under \
                     Domains."
                ));
                continue;
            }
            // A star could cover an address of Podnest, which only the page for domains checks.
            if let Err(error) = read_host("host", host) {
                let reason = refusal(error)?;
                item.notes.push(format!("Its address {shown} is not added. {reason}"));
                continue;
            }
            let mut create = CreateDomain::new(id, host);
            create.path.clone_from(path);
            create.port = domain.port.map(i64::from);
            if let Err(error) = create.preview(self.tx).await {
                let reason = refusal(error)?;
                item.notes.push(format!("Its address {shown} is not added. {reason}"));
                continue;
            }
            if let Some(cx) = self.cx {
                create.apply(cx, self.tx).await?;
            } else {
                domains::Entity::insert(domains::ActiveModel {
                    id: Set(new_id("dom")),
                    service_id: Set(id.to_owned()),
                    host: Set(read_host("host", host)?),
                    path: Set(path.clone()),
                    port: Set(create.port),
                    headers: Set(Json(json!({}))),
                    access_rules: Set(Json(json!({}))),
                    status: Set(WAITING.to_owned()),
                    ..Default::default()
                })
                .exec_without_returning(&**self.tx)
                .await?;
            }
            item.notes.push(format!(
                "Its address {shown} is added, but it still leads to the old server. It starts to \
                 work here once you point the name to this server."
            ));
        }
        Ok(())
    }

    /// Only the folders of apps, and empty. The volumes of a stack are in its file.
    async fn mounts(&self, id: &str, found: &FoundService, item: &mut Item) -> Result<()> {
        let is_app = matches!(found.what, What::App { .. });
        for mount in &found.mounts {
            let path = &mount.path;
            let MountKind::Volume { name } = &mount.what else {
                item.notes.push(not_brought(mount));
                continue;
            };
            if !is_app {
                item.notes.push(not_brought(mount));
                continue;
            }
            let create = CreateVolume::new(id, tidy(name), path);
            let shown = match create.preview(self.tx).await {
                Ok(change) => change.after,
                Err(error) => {
                    let reason = refusal(error)?;
                    item.notes.push(format!("Its storage {name} at {path} is not added. {reason}"));
                    continue;
                }
            };
            if let Some(cx) = self.cx {
                create.apply(cx, self.tx).await?;
            } else {
                volumes::Entity::insert(volumes::ActiveModel {
                    id: Set(new_id("vol")),
                    service_id: Set(id.to_owned()),
                    name: Set(shown["name"].as_str().unwrap_or_default().to_owned()),
                    mount_path: Set(shown["mount_path"].as_str().unwrap_or_default().to_owned()),
                    kind: Set(VolumeKind::Volume),
                    ..Default::default()
                })
                .exec_without_returning(&**self.tx)
                .await?;
            }
            item.notes.push(format!(
                "It gets a volume {name} at {path}. The volume is empty and belongs to this app \
                 alone. What the old one holds is not brought over."
            ));
        }
        Ok(())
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
                item.notes.push(left_out(&var.name, &reason));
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
        let FoundRules {
            pages,
            allow_ips,
            block_ips,
            headers,
            redirects,
            compress,
            bots,
            searchable,
        } = rules.clone();
        let shown = ShownRules {
            allow_ips: allow_ips.clone(),
            block_ips: block_ips.clone(),
            headers: headers.clone(),
            pages: pages.iter().map(|(status, page)| (status.clone(), page.len())).collect(),
            redirects: redirects.clone(),
            compress,
            bots: bots.clone(),
            searchable,
        };
        let change = ChangeSiteRules {
            pages: Some(pages),
            allow_ips: Some(allow_ips),
            block_ips: Some(block_ips),
            headers: Some(headers),
            redirects: Some(redirects),
            compress: Some(compress),
            bots: Some(bots),
            searchable: Some(searchable),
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

    async fn pause(&self, service_id: &str, item: &mut Item) -> Result<()> {
        item.notes.push(
            "A push did not deploy it there, so automatic deploys are paused here too. New versions \
             are built, also the first, but visitors see one only after you choose \"Resume and \
             publish the newest\"."
                .to_owned(),
        );
        let Some(cx) = self.cx else { return Ok(()) };
        services::Entity::update_many()
            .col_expr(services::Column::AutoDeployPausedAt, Expr::value(cx.clock.now_ms()))
            .filter(services::Column::Id.eq(service_id))
            .exec(&**self.tx)
            .await?;
        Ok(())
    }
}

/// A service that was made.
struct Saved {
    id: String,
    address: String,
    /// What the action's preview says.
    shown: Value,
    warnings: Vec<String>,
}

/// What is known about the other services when one is made.
struct Known<'a> {
    /// The new address for each old one.
    addresses: &'a HashMap<String, String>,
    elsewhere: &'a Names<'a>,
    /// Stacks of the same environment that have no new address yet.
    later: &'a Names<'a>,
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

/// Several copies of a program damage the files that they share. A folder of the old server counts
/// too, because the app still wants its files somewhere.
fn one_copy_with_files(mounts: &[FoundMount], item: &mut Item) {
    let keeps = |mount: &FoundMount| !matches!(mount.what, MountKind::File { .. });
    let there = copies(&json!(item.settings));
    if there > 1 && mounts.iter().any(keeps) {
        item.settings.remove("copies");
        item.notes.push(format!(
            "It had {there} copies there. It has one here, because it keeps files, and most \
             programs damage their files if several copies write to them."
        ));
    }
}

fn left_out(name: &str, reason: &str) -> String {
    let name: String = name.chars().take(LONGEST_NAME).collect();
    format!("The env var {name} is left out. {reason}")
}

/// `None` if the file is in Git or cannot be read. Missing values do not matter, as in the check.
fn read_file(stack: &Stack) -> Option<Project> {
    let env = |name: &str| {
        Some(stack.env.get(name).map_or_else(|| "1".to_owned(), |value| value.expose().to_owned()))
    };
    Project::read(stack.compose.expose(), &env).ok()
}

fn names<'a>(
    services: &'a [FoundService],
    hosts: &'a [OldHosts],
) -> impl Iterator<Item = (&'a str, &'a str)> {
    let one = |(service, hosts): (&'a FoundService, &'a OldHosts)| {
        hosts.iter().map(|(host, _)| (host.as_str(), service.name.as_str()))
    };
    services.iter().zip(hosts).flat_map(one)
}

fn old_hosts(found: &FoundService) -> OldHosts {
    let Some(old) = &found.old_address else { return Vec::new() };
    let What::Compose { stack, .. } = &found.what else { return vec![(old.clone(), None)] };
    let parts = read_file(stack).map(|project| project.services).unwrap_or_default();
    parts
        .into_keys()
        .flat_map(|part| {
            // The containers of Coolify, and those of Docker Compose itself.
            [format!("{part}-{old}"), format!("{old}-{part}-1")]
                .map(|host| (host, Some(part.clone())))
        })
        .collect()
}

/// The same env vars without their values: each one stands for itself, or is a number, because the
/// file can want one there.
fn without_values(env: &BTreeMap<String, Secret>, number: bool) -> BTreeMap<String, Secret> {
    let new = |name: &String| if number { "1".to_owned() } else { format!("${{{name}}}") };
    env.keys().map(|name| (name.clone(), new(name).into())).collect()
}

/// The file itself says what stands after `${NAME:?`, which could be anything.
fn without_hint(text: &str) -> String {
    let hint = |text: &str| {
        let (start, _) = text.strip_prefix("The variable ")?.split_once(" needs a value (")?;
        Some(format!("The variable {start} needs a value. Add it to the env vars."))
    };
    // The words after this repeat what stands at that place.
    if text.starts_with("The file cannot be read") {
        return "There is a mistake in the file, so it cannot be read.".to_owned();
    }
    hint(text).unwrap_or_else(|| text.to_owned())
}

/// What is different here for a stack that came over.
fn around_stack(project: &Project, without_values: &Stack, address: &str) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(part) = project.services.keys().next() {
        notes.push(format!(
            "Other services of the environment reach its parts at addresses such as \
             {address}--{part}."
        ));
    }
    let ports = |project: &Project| -> BTreeSet<u16> {
        let ports = project.services.values().flat_map(|service| &service.ports);
        ports.filter_map(|port| port.server).collect()
    };
    if !ports(project).is_empty() {
        // A number can come from an env var. Then it is not repeated.
        let known = read_file(without_values).as_ref().map(ports).unwrap_or_default();
        let known: Vec<_> = known.iter().map(u16::to_string).collect();
        let known =
            if known.is_empty() { String::new() } else { format!(": {}", known.join(", ")) };
        notes.push(format!(
            "Its file opens ports of the server{known}. They stay closed here until you allow \
             them in its settings. A website does not need them."
        ));
    }
    notes
}

/// Where `engine` sends the visitors of a domain: to the page that names it, then to the one with
/// its port, then to the first.
fn page_of<'a>(pages: &'a [Web], domain: &FoundDomain) -> Option<&'a Web> {
    let host = read_host("host", &domain.host).ok();
    let named = pages.iter().find(|web| host.is_some() && web.host == host);
    let by_port = || pages.iter().find(|web| Some(web.port) == domain.port);
    named.or_else(by_port).or(pages.first())
}

/// Whether a domain of a stack leads to the same part as before.
fn leads_right(pages: &[Web], domain: &FoundDomain) -> bool {
    let Some(part) = &domain.service else { return true };
    page_of(pages, domain)
        .is_some_and(|web| web.service == *part && domain.port.is_none_or(|port| port == web.port))
}

/// Where two parts of a stack have the same port, a page has to name its domain.
fn name_domains(pages: &mut [Web], found: &[FoundDomain]) {
    for domain in found {
        if leads_right(pages, domain) {
            continue;
        }
        let page = pages.iter_mut().find(|web| {
            web.host.is_none()
                && domain.service.as_ref() == Some(&web.service)
                && domain.port.is_none_or(|port| port == web.port)
        });
        if let (Some(page), Ok(host)) = (page, read_host("host", &domain.host)) {
            page.host = Some(host);
        }
    }
}

/// Something the service had that Podnest cannot create here.
fn not_brought(FoundMount { path, what }: &FoundMount) -> String {
    match what {
        MountKind::Volume { name } => {
            format!("Its storage {name} at {path} is not brought over, nor what is in it.")
        }
        MountKind::File { .. } => format!("The file {path} is not brought over."),
        MountKind::Folder { host_path } => format!(
            "The folder {host_path} of the old server, which it had at {path}, is not brought over."
        ),
    }
}

fn with_new_hosts(vars: &[FoundVar], addresses: &HashMap<String, String>) -> Vec<FoundVar> {
    let new = |var: &FoundVar| {
        let value =
            rename_hosts(var.value.expose(), |host| addresses.get(host).map(String::as_str));
        FoundVar { value: value.into(), ..var.clone() }
    };
    vars.iter().map(new).collect()
}

fn note_hosts(vars: &[FoundVar], hosts: &Names<'_>, why: &str, notes: &mut Vec<String>) {
    for var in vars {
        let mut hit = BTreeSet::<&str>::new();
        rename_hosts(var.value.expose(), |host| {
            hit.extend(hosts.get(host));
            None
        });
        for name in hit {
            let var = &var.name;
            notes.push(format!("Its env var {var} names {name}, {why}, so it needs a new value."));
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
