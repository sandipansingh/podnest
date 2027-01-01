//! Services. Apps can be made here. Databases, Compose stacks and one-click services have more to
//! prepare, so their areas have actions of their own.

mod docker;
mod dockerfile;
mod settings;
mod source;
mod start;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, clean_name, new_id, slug};
use podnest_db::{
    WriteTx,
    entities::{deploys, servers, services},
    kinds::{ServiceKind, SourceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QuerySelect, QueryTrait,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{
        environments::Place,
        gate, git_polls, host_network, ports,
        previews::open_copies,
        projects::move_services,
        servers::check_place,
        spread::{
            copies_of, refuse_grpc, refuse_servers, refuse_servers_with_https, refuse_several,
        },
        teams::{app_defaults::AppDefaults, limits},
        volumes::beside_folders,
    },
    mark, register_action,
};

pub(crate) use docker::check_user;
pub use docker::{DockerOptions, Ulimit};
pub use dockerfile::{FILE as PASTED_FILE, ShowDockerfile, ShownDockerfile, open_dockerfile};
pub(crate) use dockerfile::{refused_dockerfile, seal_dockerfile};
pub use settings::{
    AppSettings, BaseImage, BuildMethod, BuildPlace, MOST_COPIES, PrivateSubmodule, Reach, copies,
    free_domain, is_by_hand, most_copies, only_jobs,
};
pub use source::SourceSpec;
pub use start::start_line;

/// A service with everything around it.
#[derive(Clone, Debug)]
pub struct Found {
    pub service: services::Model,
    pub place: Place,
}

impl Found {
    /// Also finds what is in the bin.
    pub async fn find(db: &impl ConnectionTrait, id: &str) -> Result<Self> {
        let service = services::Entity::find_by_id(id).one(db).await?;
        let service = service.ok_or_else(|| Error::not_found("service"))?;
        let place = Place::find(db, &service.environment_id).await?;
        Ok(Self { service, place })
    }

    pub async fn find_active(db: &impl ConnectionTrait, id: &str) -> Result<Self> {
        let found = Self::find(db, id).await?;
        let active = found.service.deleted_at.is_none() && found.place.is_active();
        if active { Ok(found) } else { Err(Error::not_found("service")) }
    }

    /// The actions here are only for apps. Other kinds have actions of their own.
    /// Fails for other kinds of services, which are not changed the same way.
    pub(crate) fn app(self) -> Result<Self> {
        if self.service.kind == ServiceKind::App { Ok(self) } else { Err(Error::NotBuiltYet) }
    }

    pub fn target(&self) -> Target {
        self.place.target("service", &self.service.id)
    }
}

#[derive(Serialize, Deserialize)]
pub struct CreateService {
    id: String,
    source_id: String,
    pub environment_id: String,
    pub server_id: String,
    pub kind: ServiceKind,
    pub name: String,
    pub source: Option<SourceSpec>,
    pub settings: BTreeMap<String, Value>,
    /// A pasted Dockerfile, which is then the source.
    #[serde(default, with = "maybe_sealed")]
    pub dockerfile: Option<Secret>,
}

impl CreateService {
    pub fn new(
        environment_id: impl Into<String>,
        kind: ServiceKind,
        name: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("svc"),
            source_id: new_id("src"),
            environment_id: environment_id.into(),
            server_id: LOCAL_SERVER.to_owned(),
            kind,
            name: name.into(),
            source: None,
            settings: BTreeMap::new(),
            dockerfile: None,
        }
    }

    fn source(&self) -> Option<SourceSpec> {
        let pasted = || self.dockerfile.as_ref().map(|_| SourceSpec::of(SourceKind::Inline));
        self.source.clone().or_else(pasted)
    }

    /// What was asked for, and for the rest what the team wants for new apps.
    async fn settings(&self, tx: &WriteTx, team_id: &str) -> Result<Value> {
        let defaults = AppDefaults::of(&**tx, team_id).await?;
        // `null` says that the app shall have the usual one.
        let defaults = defaults.settings().filter(|(name, _)| !self.settings.contains_key(*name));
        let defaults: Value = defaults.collect();
        Ok(merge(&defaults, &self.settings))
    }
}

register_action!(CreateService);

#[async_trait]
impl Action for CreateService {
    const NAME: &'static str = "services.create";
    const PERMISSION: &'static str = "services.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let place = Place::find_active(&**tx, &self.environment_id).await?;
        Ok(place.target("service", &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let team_id = Place::find(&**tx, &self.environment_id).await?.project.team_id;
        let settings = AppSettings::read(&merge(&json!({}), &self.settings))?;
        let source = self.source.iter().flat_map(|source| source.needs(None, &team_id));
        Ok(source
            .chain(BaseImage::needs(&settings.base_images, &[], &team_id))
            .chain(PrivateSubmodule::needs(&settings.submodules, &[], &team_id))
            .collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if self.kind != ServiceKind::App {
            return Err(Error::NotBuiltYet);
        }
        let team_id = Place::find(&**tx, &self.environment_id).await?.project.team_id;
        let server = servers::Entity::find_by_id(&self.server_id).one(&**tx).await?;
        check_place(server, &team_id)?;
        let source = self.source();
        if let Some(source) = &source {
            source.check(tx, &team_id).await?;
        }
        let name = clean_name(&self.name)?;
        let settings = self.settings(tx, &team_id).await?;
        let read = AppSettings::read(&settings)?;
        check_pasted(source.as_ref(), &read, &self.settings, self.dockerfile.as_ref())?;
        BaseImage::check_connections(&read.base_images, tx, &team_id).await?;
        PrivateSubmodule::check_connections(&read.submodules, tx, &team_id).await?;
        let mut after = json!({
            "name": name,
            "slug": free_slug(tx, &name).await?,
            "source": source,
            "settings": settings,
        });
        if let Some(text) = &self.dockerfile {
            after[dockerfile::KEY] = json!(dockerfile::about(text));
        }
        Ok(Change { after, ..Default::default() })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        self.dockerfile.iter().map(|text| (dockerfile::KEY, text.clone())).collect()
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let name = clean_name(&self.name)?;
        let team_id = Place::find(&**tx, &self.environment_id).await?.project.team_id;
        let mut settings = self.settings(tx, &team_id).await?;
        if let Some(text) = &self.dockerfile {
            settings[dockerfile::KEY] = json!(seal_dockerfile(cx, &self.id, text)?);
        }
        services::Entity::insert(services::ActiveModel {
            id: Set(self.id.clone()),
            environment_id: Set(self.environment_id.clone()),
            server_id: Set(self.server_id.clone()),
            kind: Set(self.kind),
            slug: Set(free_slug(tx, &name).await?),
            name: Set(name),
            settings: Set(Json(settings)),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        if let Some(source) = self.source() {
            source.save(tx, &self.source_id, &self.id).await?;
        }
        limits::hold(tx, &self.environment_id, Some(&self.id)).await?;
        let undo = Undo::Run {
            action: DeleteService::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&Found::find(&**tx, &self.id).await?),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes a service. The new values are used by the next deploy.
#[derive(Serialize, Deserialize)]
pub struct ChangeService {
    id: String,
    source_id: String,
    pub name: Option<String>,
    /// Replaces the whole source.
    pub source: Option<SourceSpec>,
    /// Only used by undo, for a service that had no source before.
    no_source: bool,
    /// Only the ones to change. `null` puts one back to its default.
    pub settings: BTreeMap<String, Value>,
    /// A pasted Dockerfile, which is then the source.
    #[serde(default, with = "maybe_sealed")]
    pub dockerfile: Option<Secret>,
    /// Only used by undo: the sealed text from before, or nothing in it if there was none.
    #[serde(default)]
    old_dockerfile: Option<String>,
}

impl ChangeService {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            source_id: new_id("src"),
            name: None,
            source: None,
            no_source: false,
            settings: BTreeMap::new(),
            dockerfile: None,
            old_dockerfile: None,
        }
    }

    fn source(&self) -> Option<SourceSpec> {
        let pasted = || self.dockerfile.as_ref().map(|_| SourceSpec::of(SourceKind::Inline));
        self.source.clone().or_else(pasted)
    }

    /// Another source also takes the pasted text away.
    fn changes_code(&self) -> bool {
        self.source.is_some() || self.no_source || self.dockerfile.is_some()
    }

    /// Whoever names the pasted source again without a text means the one that is saved.
    fn keeps_dockerfile(&self, found: &Found) -> bool {
        let pasted = |source: &SourceSpec| source.kind == SourceKind::Inline;
        self.source.as_ref().is_some_and(pasted)
            && self.dockerfile.is_none()
            && self.old_dockerfile.is_none()
            && saved_dockerfile(found).is_some()
    }
}

register_action!(ChangeService);

#[async_trait]
impl Action for ChangeService {
    const NAME: &'static str = "services.change";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.id).await?.app()?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let found = Found::find(&**tx, &self.id).await?;
        let team_id = &found.place.project.team_id;
        let mut needs = Vec::new();
        // Whoever changes what runs beside folders of the server has these folders too.
        if self.changes_code() || !self.settings.is_empty() {
            needs.extend(beside_folders(tx, &self.id).await?);
        }
        let saved = &found.service.settings.0;
        let mut other_code = self.no_source;
        if let Some(source) = &self.source {
            let now = SourceSpec::find(&**tx, &self.id).await?;
            needs.extend(source.needs(now.as_ref(), team_id));
            other_code = !now.is_some_and(|now| source.is_same_code(&now));
            needs.extend(git_polls::needs_for_code(&**tx, &found).await?);
        }
        if other_code || self.settings.contains_key("submodules") {
            let new = AppSettings::read(&merge(saved, &self.settings))?.submodules;
            // A yes is only for the code that a person knew.
            let now = match AppSettings::read(saved) {
                Ok(now) if !other_code => now.submodules,
                _ => Vec::new(),
            };
            needs.extend(PrivateSubmodule::needs(&new, &now, team_id));
        }
        if self.settings.contains_key("base_images") {
            let new = AppSettings::read(&merge(saved, &self.settings))?.base_images;
            let now = AppSettings::read(saved).map(|now| now.base_images).unwrap_or_default();
            needs.extend(BaseImage::needs(&new, &now, team_id));
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.id).await?;
        let source = self.source();
        if let Some(source) = &source {
            source.check(tx, &found.place.project.team_id).await?;
        }
        let (mut after, mut warnings) = (json!({}), Vec::new());
        if let Some(name) = &self.name {
            after["name"] = json!(clean_name(name)?);
        }
        let merged = merge(&found.service.settings.0, &self.settings);
        if self.changes_code() {
            after["source"] = json!(source);
        }
        if self.changes_code() && !self.keeps_dockerfile(&found) {
            after[dockerfile::KEY] = match (&self.dockerfile, &self.old_dockerfile) {
                (Some(text), _) => json!(dockerfile::about(text)),
                (None, Some(old)) if !old.is_empty() => json!("The text from before"),
                _ => Value::Null,
            };
        }
        if self.changes_code() || !self.settings.is_empty() {
            let source = match source {
                None if !self.no_source => SourceSpec::find(&**tx, &self.id).await?,
                source => source,
            };
            let settings = AppSettings::read(&merged)?;
            check_pasted(source.as_ref(), &settings, &self.settings, self.dockerfile.as_ref())?;
        }
        if !self.settings.is_empty() {
            let settings = AppSettings::read(&merged)?;
            if host_network::is_on(&**tx, &self.id).await? {
                host_network::check_settings(&merged)?;
            }
            if self.settings.contains_key("base_images") {
                let team_id = &found.place.project.team_id;
                BaseImage::check_connections(&settings.base_images, tx, team_id).await?;
            }
            if self.settings.contains_key("submodules") {
                let team_id = &found.place.project.team_id;
                PrivateSubmodule::check_connections(&settings.submodules, tx, team_id).await?;
            }
            if most_copies(&merged) > most_copies(&found.service.settings.0) {
                refuse_several(tx, &self.id).await?;
            }
            if settings.https_inside {
                refuse_servers_with_https(tx, &self.id).await?;
            }
            if settings.most_copies.is_some() {
                refuse_servers(tx, &self.id).await?;
            }
            if settings.grpc {
                refuse_grpc(tx, &self.id).await?;
            }
            after["settings"] = json!(self.settings);
            warnings.extend(self.check_reach(tx, &found, settings.reach).await?);
        }
        let before = self.current(tx, &found).await?;
        Ok(Change { before, after, warnings })
    }

    fn hidden(&self) -> Vec<(&'static str, Secret)> {
        self.dockerfile.iter().map(|text| (dockerfile::KEY, text.clone())).collect()
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = Found::find_active(&**tx, &self.id).await?;
        let before = self.current(tx, &found).await?;
        let args = json!({
            "id": self.id,
            "source_id": new_id("src"),
            "name": before["name"],
            "source": before["source"],
            "no_source": before.get("source").is_some_and(Value::is_null),
            "settings": before.get("settings").unwrap_or(&json!({})),
            "old_dockerfile": self.changes_code().then(|| saved_dockerfile(&found).unwrap_or("")),
        });
        let mut row = found.service.clone().into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        let mut settings = merge(&found.service.settings.0, &self.settings);
        if self.changes_code() && !self.keeps_dockerfile(&found) {
            let sealed = match (&self.dockerfile, &self.old_dockerfile) {
                (Some(text), _) => Some(seal_dockerfile(cx, &self.id, text)?),
                (None, old) => old.clone().filter(|old| !old.is_empty()),
            };
            settings = merge(&settings, &[(dockerfile::KEY.to_owned(), json!(sealed))].into());
        }
        let grows = limits::grows(&found.service.settings.0, &settings);
        row.settings = Set(Json(settings));
        let changed = row.update(&**tx).await?;
        if Reach::of(&changed) != Reach::of(&found.service) {
            if Reach::of(&changed) != Reach::Public {
                close_previews(tx, &changed).await?;
            }
            gate::apply_routes(cx, tx, &self.id).await?;
        }
        if grows {
            limits::hold(tx, &found.service.environment_id, Some(&self.id)).await?;
        }
        if let Some(source) = self.source() {
            source.save(tx, &self.source_id, &self.id).await?;
        } else if self.no_source {
            SourceSpec::remove(tx, &self.id).await?;
        }
        let expects = self.current(tx, &Found::find(&**tx, &self.id).await?).await?;
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// The open previews of an app show the same app, so they close with it. After it is open again, each
/// follows with its next commit.
async fn close_previews(tx: &WriteTx, app: &services::Model) -> Result<()> {
    for copy in open_copies(&**tx, &app.id).await? {
        let Some(copy) = services::Entity::find_by_id(copy).one(&**tx).await? else { continue };
        if Reach::of(&copy) == Reach::Public {
            let mut settings = copy.settings.0.clone();
            settings["reach"] = app.settings.0["reach"].clone();
            let mut copy = copy.into_active_model();
            copy.settings = Set(Json(settings));
            copy.update(&**tx).await?;
        }
    }
    Ok(())
}

impl ChangeService {
    /// What to say before other people can open the app, or no longer can.
    async fn check_reach(&self, tx: &WriteTx, found: &Found, new: Reach) -> Result<Vec<String>> {
        let old = Reach::of(&found.service);
        if old == new {
            return Ok(Vec::new());
        }
        if new != Reach::Public && !copies_of(&**tx, &self.id).await?.is_empty() {
            return Err(Error::conflict(
                "This app runs on several servers, which share its visitors. Choose only its own \
                 server first.",
            ));
        }
        let warning = match (old, new) {
            (Reach::Public, _) => {
                "Its addresses, own domains and open previews stop answering at once."
            }
            (Reach::Private, Reach::Public) => "Everyone on the internet can open it at once.",
            (_, Reach::Public) => {
                "Everyone on the internet can open it after its next deploy, which must answer \
                 over HTTP."
            }
            _ => "This counts from its next deploy.",
        };
        let mut warnings = vec![warning.to_owned()];
        if new != Reach::Public
            && let Some(open) = ports::open_to_everyone(&**tx, &self.id).await?
        {
            warnings.push(format!("On the server, everyone can still reach {open}."));
        }
        Ok(warnings)
    }

    /// What the service has now, only for the parts that this changes.
    async fn current(&self, tx: &WriteTx, found: &Found) -> Result<Value> {
        let mut now = json!({});
        if self.name.is_some() {
            now["name"] = json!(found.service.name);
        }
        if self.changes_code() {
            now["source"] = json!(SourceSpec::find(&**tx, &self.id).await?);
            let sealed = saved_dockerfile(found).map(|text| mark(&text.to_owned().into()));
            now[dockerfile::KEY] = json!(sealed);
        }
        if !self.settings.is_empty() {
            let of = |name: &String| (name.clone(), found.service.settings.0[name].clone());
            now["settings"] = self.settings.keys().map(of).collect();
        }
        Ok(now)
    }
}

fn saved_dockerfile(found: &Found) -> Option<&str> {
    found.service.settings.0[dockerfile::KEY].as_str()
}

/// `settings` are all of them, and `given` those that somebody sent.
fn check_pasted(
    source: Option<&SourceSpec>,
    settings: &AppSettings,
    given: &BTreeMap<String, Value>,
    text: Option<&Secret>,
) -> Result<()> {
    if given.contains_key(dockerfile::KEY) {
        let message = "Send the text of the Dockerfile beside the settings, not in them.";
        return Err(Error::invalid(dockerfile::KEY, message));
    }
    let pasted = source.is_some_and(|source| source.kind == SourceKind::Inline);
    if let Some(text) = text {
        if !pasted {
            let message = "Send either a Dockerfile or another source, not both.";
            return Err(Error::invalid(dockerfile::KEY, message));
        }
        dockerfile::check(text)?;
    }
    if pasted { dockerfile::check_settings(settings) } else { Ok(()) }
}

/// Like `for_sealing`, for a value that may be missing.
pub(crate) mod maybe_sealed {
    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<Secret>, to: S) -> Result<S::Ok, S::Error> {
        value.as_ref().map(Secret::expose).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Secret>, D::Error> {
        Option::deserialize(from)
    }
}

/// Moves a service with its volumes to the bin. Its containers stop and its data stays.
#[derive(Serialize, Deserialize)]
pub struct DeleteService {
    pub id: String,
}

register_action!(DeleteService);

#[async_trait]
impl Action for DeleteService {
    const NAME: &'static str = "services.delete";
    const PERMISSION: &'static str = "services.delete";
    const RISK: Risk = Risk::Risky;
    const AI_MAY_BE_ALLOWED: bool = true;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.id).await?.app()?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&Found::find_active(&**tx, &self.id).await?);
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        let warnings = vec!["It stops, and its address no longer answers.".to_owned()];
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        move_to(cx, tx, &self.id, Some(cx.clock.now_ms()), RestoreService::NAME).await
    }
}

#[derive(Serialize, Deserialize)]
pub struct RestoreService {
    pub id: String,
}

register_action!(RestoreService);

#[async_trait]
impl Action for RestoreService {
    const NAME: &'static str = "services.restore";
    const PERMISSION: &'static str = "services.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find(&**tx, &self.id).await?.app()?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find(&**tx, &self.id).await?;
        if found.service.deleted_at.is_none() {
            return Err(Error::conflict("This service is not in the bin."));
        }
        if !found.place.is_active() {
            let message = "Its environment or project is in the bin. Restore that first.";
            return Err(Error::conflict(message));
        }
        let before = describe(&found);
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let done = move_to(cx, tx, &self.id, None, DeleteService::NAME).await?;
        let environment_id = Found::find(&**tx, &self.id).await?.service.environment_id;
        limits::hold(tx, &environment_id, Some(&self.id)).await?;
        Ok(done)
    }
}

/// Moves any service in or out of the bin. `back` is the action that undoes it.
pub(crate) async fn move_to(
    cx: &Cx,
    tx: &WriteTx,
    id: &str,
    to: Option<i64>,
    back: &'static str,
) -> Result<(Ref, Undo)> {
    let from = Found::find(&**tx, id).await?.service.deleted_at;
    let itself = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::Id.eq(id))
        .into_query();
    move_services(cx, tx, itself, from, to).await?;
    let expects = describe(&Found::find(&**tx, id).await?);
    let undo = Undo::Run { action: back, args: json!({ "id": id }), expects };
    Ok((Ref { id: id.to_owned() }, undo))
}

fn describe(found: &Found) -> Value {
    json!({ "name": found.service.name, "in_bin": found.service.deleted_at.is_some() })
}

/// The saved settings with some of them changed. `null` removes one, so its default counts again.
fn merge(saved: &Value, change: &BTreeMap<String, Value>) -> Value {
    let mut all = saved.as_object().cloned().unwrap_or_default();
    for (name, value) in change {
        if value.is_null() {
            all.remove(name);
        } else {
            all.insert(name.clone(), value.clone());
        }
    }
    Value::Object(all)
}

/// The slug becomes the web address, so it is used once on the whole install, also in the bin.
/// Every area that makes services uses this.
pub async fn free_slug(tx: &WriteTx, name: &str) -> Result<String> {
    let taken: Vec<String> = services::Entity::find()
        .select_only()
        .column(services::Column::Slug)
        .into_tuple()
        .all(&**tx)
        .await?;
    // `<app>-<url_id>` is the address of one deploy.
    let wanted = slug(name, |_| false);
    let end = wanted.rsplit('-').next().unwrap_or_default();
    let deploy = deploys::Entity::find().filter(deploys::Column::UrlId.eq(end)).one(&**tx).await?;
    let is_deploy = deploy.is_some();
    Ok(slug(name, |slug| taken.iter().any(|taken| taken == slug) || (is_deploy && slug == wanted)))
}
