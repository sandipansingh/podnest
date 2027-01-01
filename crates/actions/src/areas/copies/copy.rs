//! Copies services with their settings. A copy shares nothing with its original: it has its own
//! address and empty storage, and it never answers for the original's domains.

use std::collections::{BTreeSet, HashMap};

use podnest_core::{Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::{
        backup_plans, crons, databases, deploys, domains, env_vars, environments, limits,
        service_tags, services, sources, volumes,
    },
    kinds::{EnvironmentKind, ScopeType, ServiceKind, VolumeKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
        QueryOrder,
    },
    values::Json,
};
use serde_json::json;

use super::addresses::Renamed;
use crate::{
    Cx,
    areas::{
        app_sleep,
        compose::{Content, Project, StackSettings},
        databases::{APPLY, password_place},
        deploy_keys, deploy_times, deploy_waits, disk,
        env_vars::{open, place},
        gate, git_polls, image_updates, log_export, notes, old_logs, ports, previews, repo_ids,
        request_logs, self_heal,
        services::{free_slug, open_dockerfile, seal_dockerfile},
        site_rules, spread, visitor_access,
        volumes::{file_content, owner_text, save_file},
    },
};

/// A one-click service is part of the list of its area, which also keeps it up to date. Installing it
/// a second time takes one click, and gives it passwords of its own.
pub fn can_copy(kind: ServiceKind) -> bool {
    !matches!(kind, ServiceKind::Template)
}

/// The environments of a project that a copy gets. A preview may hold a stranger's code, which must
/// not get the env vars of the team, so previews are never copied.
pub async fn environments_of(tx: &WriteTx, project_id: &str) -> Result<Vec<environments::Model>> {
    Ok(environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project_id))
        .filter(environments::Column::DeletedAt.is_null())
        .filter(environments::Column::Kind.ne(EnvironmentKind::Preview))
        .order_by_asc(environments::Column::Id)
        .all(&**tx)
        .await?)
}

pub async fn services_of(tx: &WriteTx, environment_id: &str) -> Result<Vec<services::Model>> {
    Ok(services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(environment_id))
        .filter(services::Column::DeletedAt.is_null())
        .order_by_asc(services::Column::Id)
        .all(&**tx)
        .await?)
}

/// What a person should know before these are copied.
pub async fn warnings(tx: &WriteTx, all: &[services::Model]) -> Result<Vec<String>> {
    let copied = all.iter().filter(|service| can_copy(service.kind));
    let ids: Vec<&str> = copied.clone().map(|service| &*service.id).collect();
    let mut warnings = Vec::new();
    for service in all.iter().filter(|service| !can_copy(service.kind)) {
        warnings.push(format!(
            "\"{}\" is not copied. Install it a second time from the one-click services.",
            service.name
        ));
    }
    if copied.clone().any(|service| service.kind != ServiceKind::Database) {
        warnings.push("The copied apps start with their first deploy.".to_owned());
    }
    for service in copied.clone().filter(|service| service.kind == ServiceKind::Compose) {
        let settings = StackSettings::read(&service.settings.0)?;
        let name = &service.name;
        if settings.open_ports {
            warnings.push(format!("The ports that \"{name}\" opens on the server stay with it."));
        }
        if !settings.server_folders.is_empty() {
            warnings.push(format!(
                "The copy of \"{name}\" may not use its folders of the server: {}. It cannot start \
                 until the owner of this install allows them for it, or its file no longer names \
                 them.",
                settings.server_folders.join(", ")
            ));
        }
        warnings.push(format!(
            "If the Compose file of \"{name}\" itself names another app or database of the \
             environment, change that name in the copy. Env vars get the new names."
        ));
    }
    if copied.clone().any(|service| service.kind == ServiceKind::Database) {
        let text = "The copied databases start empty, with the password of the original.";
        warnings.push(text.to_owned());
    }
    let found = domains::Entity::find().filter(domains::Column::ServiceId.is_in(ids.clone()));
    if found.count(&**tx).await? > 0 {
        warnings.push("Own domains stay with the original.".to_owned());
    }
    let apps = copied.clone().filter(|service| service.kind != ServiceKind::Database);
    let found = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.is_in(apps.map(|service| &*service.id)))
        .filter(volumes::Column::DeletedAt.is_null())
        .filter(volumes::Column::Kind.eq(VolumeKind::Volume));
    if found.count(&**tx).await? > 0 {
        warnings.push("The storage of the copied apps starts empty.".to_owned());
    }
    let found = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.is_in(ids.clone()))
        .filter(volumes::Column::DeletedAt.is_null())
        .filter(volumes::Column::Kind.eq(VolumeKind::Folder));
    if found.count(&**tx).await? > 0 {
        let text = "Folders of the server are not connected to the copy.";
        warnings.push(text.to_owned());
    }
    for service in copied.clone().filter(|service| service.kind == ServiceKind::App) {
        if !service.settings.0["dockerfile"].is_null() {
            warnings.push(format!(
                "If the Dockerfile of \"{}\" itself names another app or database of the \
                 environment, change that name in the copy. Env vars get the new names.",
                service.name
            ));
        }
        if !ports::of(&**tx, &service.id).await?.is_empty() {
            let name = &service.name;
            warnings.push(format!("The ports that \"{name}\" opens on the server stay with it."));
        }
    }
    for service in copied.clone() {
        let off = off_in_copy(tx, &service.id).await?;
        if !off.is_empty() {
            warnings.push(format!(
                "These are off in the copy of \"{}\": {}. Switch on there what you need.",
                service.name,
                off.join(", ")
            ));
        }
    }
    let files = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.is_in(ids.clone()))
        .filter(volumes::Column::DeletedAt.is_null())
        .filter(volumes::Column::Kind.eq(VolumeKind::Database))
        .filter(volumes::Column::MarkerId.is_not_in(ids.clone()));
    for file in files.all(&**tx).await? {
        let end = "Without it, the copy loses what it writes there.";
        warnings.push(format!(
            "The copy does not get the folder of the database \"{}\" at {}. {end}",
            file.name, file.mount_path
        ));
    }
    let found = crons::Entity::find()
        .filter(crons::Column::ServiceId.is_in(ids.clone()))
        .filter(crons::Column::Enabled.eq(true));
    if found.count(&**tx).await? > 0 {
        warnings.push("Cron jobs are switched off in the copy.".to_owned());
    }
    let found = backup_plans::Entity::find().filter(backup_plans::Column::ServiceId.is_in(ids));
    if found.count(&**tx).await? > 0 {
        warnings.push("Backup plans are not copied.".to_owned());
    }
    Ok(warnings)
}

/// What the original does and its copy does not. Each of these sends data somewhere, keeps data of
/// visitors, takes the app offline, or makes more of it, so a person decides it for each app.
async fn off_in_copy(tx: &WriteTx, id: &str) -> Result<Vec<&'static str>> {
    let db = &**tx;
    let previews = previews::Wanted::read(db, id).await?;
    let updates = image_updates::wanted(db, id).await?.mode;
    let all = [
        (app_sleep::of(db, id).await?.is_some(), "sleep without visitors"),
        (!spread::copies_of(db, id).await?.is_empty(), "copies on other servers"),
        (previews.pulls || previews.branches.on, "previews"),
        (updates != image_updates::Mode::Off, "looking for a new image"),
        (request_logs::is_on(db, id).await?, "the request log"),
        (old_logs::of(db, id).await?.is_some_and(|keep| keep.on), "keeping older logs"),
        (!log_export::of(db, id).await?.is_empty(), "sending its log to other places"),
    ];
    Ok(all.into_iter().filter(|(on, _)| *on).map(|(_, what)| what).collect())
}

/// One run of copying. First everything is copied, then `finish` writes the env vars, because only
/// then all new addresses are known.
#[derive(Default)]
pub struct Copy {
    renamed: Renamed,
    /// The scopes whose env vars are still missing.
    scopes: Vec<Scope>,
    /// What keeps the copies closed, for each pair of environments that apps go from and to.
    kept: HashMap<(String, String), visitor_access::Kept>,
}

struct Scope {
    kind: ScopeType,
    from: String,
    to: String,
    /// The names in the file of a Compose project. They mean its own containers.
    own: BTreeSet<String>,
}

impl Copy {
    /// Copies what belongs to a whole project or environment, but not what is in it.
    pub async fn scope(
        &mut self,
        tx: &WriteTx,
        kind: ScopeType,
        from: &str,
        to: &str,
    ) -> Result<()> {
        // Without its limits, a copy would be a way around them.
        let limit = limits::Entity::find()
            .filter(limits::Column::ScopeType.eq(kind))
            .filter(limits::Column::ScopeId.eq(from));
        if let Some(limit) = limit.one(&**tx).await? {
            limits::Entity::insert(limits::ActiveModel {
                id: Set(new_id("lim")),
                scope_type: Set(kind),
                scope_id: Set(to.to_owned()),
                cpu_milli: Set(limit.cpu_milli),
                memory_mb: Set(limit.memory_mb),
                disk_mb: Set(limit.disk_mb),
                services_max: Set(limit.services_max),
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        let (from, to) = (from.to_owned(), to.to_owned());
        self.scopes.push(Scope { kind, from, to, own: BTreeSet::new() });
        Ok(())
    }

    /// Copies all services of an environment that can be copied.
    pub async fn environment(&mut self, cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<()> {
        for service in services_of(tx, from).await? {
            if can_copy(service.kind) {
                self.service(cx, tx, &service, &new_id("svc"), &service.name, to).await?;
            }
        }
        Ok(())
    }

    pub async fn service(
        &mut self,
        cx: &Cx,
        tx: &WriteTx,
        old: &services::Model,
        id: &str,
        name: &str,
        environment_id: &str,
    ) -> Result<()> {
        // A new name shows in the address too. Without one, the old address gets a number.
        let wanted = if name == old.name { &old.slug } else { name };
        let slug = free_slug(tx, wanted).await?;
        self.renamed.add(&old.slug, &slug);
        let mut settings = old.settings.clone();
        let mut own = BTreeSet::new();
        if old.kind == ServiceKind::Compose {
            (settings, own) = copy_stack(cx, tx, old, id).await?;
        }
        if old.kind == ServiceKind::App
            && let Some(text) = open_dockerfile(cx, &old.id, &old.settings.0)?
        {
            settings.0["dockerfile"] = json!(seal_dockerfile(cx, id, &text)?);
        }
        services::Entity::insert(services::ActiveModel {
            id: Set(id.to_owned()),
            environment_id: Set(environment_id.to_owned()),
            server_id: Set(old.server_id.clone()),
            kind: Set(old.kind),
            name: Set(name.to_owned()),
            slug: Set(slug),
            settings: Set(settings),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        // Without these, everyone could open the copy of an app that keeps people out.
        gate::save(tx, id, gate::is_own_on(&**tx, &old.id).await?).await?;
        site_rules::copy(cx, tx, &old.id, id).await?;
        let way = (old.environment_id.clone(), environment_id.to_owned());
        let kept = match self.kept.get(&way) {
            Some(kept) => kept.clone(),
            None => {
                let kept = visitor_access::to_keep(cx, tx, &way.0, &way.1).await?;
                self.kept.insert(way, kept.clone());
                kept
            }
        };
        visitor_access::keep_closed(cx, tx, kept, id).await?;
        deploy_waits::copy(tx, &old.id, id).await?;
        deploy_keys::copy(cx, tx, &old.id, id).await?;
        deploy_times::copy(tx, &old.id, id).await?;
        git_polls::copy(tx, &old.id, id).await?;
        self_heal::copy(tx, &old.id, id).await?;
        disk::copy(cx, tx, &old.id, id).await?;
        repo_ids::copy(tx, &old.id, id).await?;
        self.scope(tx, ScopeType::Service, &old.id, id).await?;
        if let Some(scope) = self.scopes.last_mut() {
            scope.own = own;
        }
        copy_source(tx, &old.id, id).await?;
        // Those of a Compose project are in its file. Its first deploy makes them.
        if old.kind != ServiceKind::Compose {
            copy_volumes(cx, tx, &old.id, id).await?;
        }
        copy_crons(tx, &old.id, id).await?;
        copy_tags(tx, &old.id, id).await?;
        notes::copy(tx, &old.id, id).await?;
        if old.kind == ServiceKind::Database {
            copy_database(cx, tx, old, id).await?;
        }
        Ok(())
    }

    /// An app with the folder of a database gets the one of the copied database, if that was copied too.
    async fn folders(&self, tx: &WriteTx) -> Result<()> {
        let services = || self.scopes.iter().filter(|scope| scope.kind == ScopeType::Service);
        let rows = volumes::Entity::find()
            .filter(volumes::Column::ServiceId.is_in(services().map(|scope| &scope.from)))
            .filter(volumes::Column::Kind.eq(VolumeKind::Database))
            .filter(volumes::Column::DeletedAt.is_null())
            .all(&**tx)
            .await?;
        let copy_of = |id: &str| services().find(|scope| scope.from == id).map(|scope| &scope.to);
        for row in rows {
            let app = copy_of(&row.service_id);
            let database = row.marker_id.as_deref().and_then(copy_of);
            let (Some(app), Some(database)) = (app, database) else { continue };
            volumes::Entity::insert(volumes::ActiveModel {
                id: Set(new_id("vol")),
                service_id: Set(app.clone()),
                name: Set(row.name),
                mount_path: Set(row.mount_path),
                kind: Set(row.kind),
                marker_id: Set(Some(database.clone())),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        Ok(())
    }

    /// Which database the copy of an env var points to: the copied one, or the same one if the copy
    /// can reach it. `None` if neither works.
    async fn database(&self, tx: &WriteTx, id: &str, app: &str) -> Result<Option<String>> {
        if let Some(copied) = self.scopes.iter().find(|scope| scope.from == id) {
            return Ok(Some(copied.to.clone()));
        }
        let place = async |id: &str| -> Result<Option<(String, String)>> {
            let row = services::Entity::find_by_id(id).one(&**tx).await?;
            Ok(row.map(|row| (row.environment_id, row.server_id)))
        };
        Ok((place(id).await? == place(app).await?).then(|| id.to_owned()))
    }

    /// Copies the env vars, with the addresses of the copied services.
    pub async fn finish(self, cx: &Cx, tx: &WriteTx) -> Result<()> {
        self.folders(tx).await?;
        for Scope { kind, from, to, own } in &self.scopes {
            let vars = env_vars::Entity::find()
                .filter(env_vars::Column::ScopeType.eq(*kind))
                .filter(env_vars::Column::ScopeId.eq(from))
                .all(&**tx)
                .await?;
            for old in vars {
                let database_id = match &old.database_id {
                    Some(database) => match self.database(tx, database, to).await? {
                        Some(database) => Some(database),
                        // It would stop every deploy. The preview says that it is left out.
                        None => continue,
                    },
                    None => None,
                };
                let id = new_id("var");
                let value = open(cx, &old)?;
                let value = value.as_ref().map_or("", Secret::expose);
                let value = self.renamed.apply_except(&old.name, value, own);
                let sealed = cx.secrets.seal(value.as_bytes(), &place(&id))?;
                env_vars::Entity::insert(env_vars::ActiveModel {
                    id: Set(id),
                    scope_type: Set(*kind),
                    scope_id: Set(to.clone()),
                    name: Set(old.name),
                    value_sealed: Set(sealed.into()),
                    secret: Set(old.secret),
                    build_time: Set(old.build_time),
                    connection_id: Set(old.connection_id),
                    store_path: Set(old.store_path),
                    database_id: Set(database_id),
                    database_part: Set(old.database_part),
                })
                .exec_without_returning(&**tx)
                .await?;
            }
        }
        Ok(())
    }
}

/// The settings of a copied Compose project, and the names in its file.
async fn copy_stack(
    cx: &Cx,
    tx: &WriteTx,
    old: &services::Model,
    id: &str,
) -> Result<(Json, BTreeSet<String>)> {
    let mut settings = StackSettings::read(&old.settings.0)?;
    let mut content = settings.open(cx, &old.id)?;
    if settings.sealed.is_some() {
        settings.seal(cx, id, &content)?;
    }
    if content.compose.expose().is_empty()
        && let Some(live) = &old.live_deploy_id
        && let Some(live) = deploys::Entity::find_by_id(live).one(&**tx).await?
    {
        // The file is in Git, and here only in the versions that were deployed.
        content = StackSettings::read(&live.settings.0)?.open(cx, &old.id)?;
    }
    Ok((Json(settings.for_copy().to_json()), names_in(&content)))
}

fn names_in(content: &Content) -> BTreeSet<String> {
    let project = Project::read(content.compose.expose(), &|_| Some("1".to_owned()));
    let services = project.map(|project| project.services).unwrap_or_default();
    let others = services.values().flat_map(|service| service.names.iter().cloned());
    services.keys().cloned().chain(others).collect()
}

async fn copy_source(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let source = sources::Entity::find().filter(sources::Column::ServiceId.eq(from));
    if let Some(source) = source.one(&**tx).await? {
        let mut row: sources::ActiveModel = source.into();
        row.id = Set(new_id("src"));
        row.service_id = Set(to.to_owned());
        sources::Entity::insert(row.reset_all()).exec_without_returning(&**tx).await?;
    }
    Ok(())
}

/// Empty ones. A folder of the server would be the same one as the original's, so it is left out.
async fn copy_volumes(cx: &Cx, tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let old = volumes::Entity::find()
        .filter(volumes::Column::ServiceId.eq(from))
        .filter(volumes::Column::Kind.is_in([VolumeKind::Volume, VolumeKind::File]))
        .filter(volumes::Column::DeletedAt.is_null())
        .all(&**tx)
        .await?;
    for volume in old {
        let id = new_id("vol");
        if volume.kind == VolumeKind::File {
            let text = file_content(cx, &**tx, &volume.id).await?;
            save_file(cx, tx, &id, &text).await?;
        }
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set(id),
            service_id: Set(to.to_owned()),
            marker_id: Set(owner_text(&volume)),
            name: Set(volume.name),
            mount_path: Set(volume.mount_path),
            kind: Set(volume.kind),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Switched off, because two apps that both send the monthly bills would be bad.
async fn copy_crons(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let old = crons::Entity::find().filter(crons::Column::ServiceId.eq(from)).all(&**tx).await?;
    for cron in old {
        crons::Entity::insert(crons::ActiveModel {
            id: Set(new_id("cron")),
            service_id: Set(Some(to.to_owned())),
            server_id: Set(None),
            name: Set(cron.name),
            schedule: Set(cron.schedule),
            time_zone: Set(cron.time_zone),
            command: Set(cron.command),
            run_if_missed: Set(cron.run_if_missed),
            enabled: Set(false),
            part: Set(cron.part),
            overlap: Set(cron.overlap),
            limit_minutes: Set(cron.limit_minutes),
            next_at: Set(None),
            run_as: Set(cron.run_as),
            no_shell: Set(cron.no_shell),
            own_copy: Set(cron.own_copy),
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

async fn copy_tags(tx: &WriteTx, from: &str, to: &str) -> Result<()> {
    let old = service_tags::Entity::find().filter(service_tags::Column::ServiceId.eq(from));
    for tag in old.all(&**tx).await? {
        service_tags::Entity::insert(service_tags::ActiveModel {
            id: Set(new_id("stg")),
            service_id: Set(to.to_owned()),
            tag_id: Set(tag.tag_id),
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// The copy keeps the password, because it is in the env vars of the apps that were copied too. It
/// is not open to the internet, even if the original is.
async fn copy_database(cx: &Cx, tx: &WriteTx, old: &services::Model, to: &str) -> Result<()> {
    let row = databases::Entity::find().filter(databases::Column::ServiceId.eq(&*old.id));
    let Some(row) = row.one(&**tx).await? else { return Ok(()) };
    let id = new_id("db");
    // While a change of the password runs, the next one is what the owner wants.
    let password = match row.next_password_sealed.as_ref().or(row.password_sealed.as_ref()) {
        Some(sealed) => {
            let plain = cx.secrets.open(sealed.as_str(), &password_place(&row.id))?;
            Some(cx.secrets.seal(&plain, &password_place(&id))?.into())
        }
        None => None,
    };
    databases::Entity::insert(databases::ActiveModel {
        id: Set(id),
        service_id: Set(to.to_owned()),
        engine: Set(row.engine),
        version: Set(row.version),
        username: Set(row.username),
        password_sealed: Set(password),
        next_password_sealed: Set(None),
        database_name: Set(row.database_name),
        public_port: Set(None),
        tls: Set(false),
    })
    .exec_without_returning(&**tx)
    .await?;
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": APPLY, "service_id": to }),
        server_id: old.server_id.clone(),
        group_key: Some(to.to_owned()),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}
