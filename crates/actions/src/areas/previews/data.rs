//! A database of its own for a preview, with a copy of the real data in which everything personal
//! is hidden.
//!
//! The preview never learns the login of the real database: its env vars name its own one from the
//! start. That one is empty until `engine` has hidden the data somewhere else and loaded the
//! result. Until then, or if that fails, no version of the preview is built or started. The code of
//! a fork never gets a copy.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::{
    WriteTx,
    entities::{backups, databases, env_vars as vars, jobs, previews, services, settings},
    kinds::{BackupState, EnvironmentKind, JobKind, JobState, ScopeType, ServiceKind},
    queue::{self, NewJob},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    actions::{deploy, vars_of},
    state::{Details, read, write},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        copies::Renamed,
        databases::{CreateDatabase, DeleteDatabase, NewDatabase, Settings, password_place},
        env_vars,
        services::Found,
    },
    register_action,
};

/// The name of the job's handler in `engine` that hides the data and loads it. Its payload is a
/// [`DataJob`].
pub const DATA: &str = "previews.data";
/// The kinds of databases whose data can be hidden.
pub const HIDEABLE: [&str; 3] = ["postgres", "mysql", "mariadb"];

/// With the ID of a service. Holds [`HiddenData`].
pub(super) const FROM: &str = "previews_data:";
/// With the ID of the service that runs a preview. Holds [`Copied`].
pub(super) const COPIED: &str = "preview_data:";

const MOST_COLUMNS: usize = 200;
const LONGEST_COLUMN: usize = 200;

/// Where the data of an app's previews comes from. Everything that can hold text is hidden.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenData {
    /// The service of the real database.
    pub database_id: String,
    /// Columns that stay as they are, as patterns for `table.column`.
    pub keep: Vec<String>,
    /// Columns that are emptied although they hold only numbers or times.
    pub hide: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataState {
    Waiting,
    Ready,
    Failed,
}

/// The data of one preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copied {
    /// The rules it is made with.
    pub from: HiddenData,
    /// Its own database. Empty if that could not be made or filled.
    pub database_id: Option<String>,
    pub state: DataState,
    /// For people. It never repeats any data.
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DataJob {
    pub handler: String,
    pub copy_id: String,
    /// The name of the container in which the data is hidden. While this job is open, nothing else
    /// removes it.
    pub trial: String,
}

pub(super) fn group(copy_id: &str) -> String {
    format!("previews.data:{copy_id}")
}

pub async fn hidden_data(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Option<HiddenData>> {
    let value = read(db, &format!("{FROM}{service_id}")).await?;
    value.map(serde_json::from_value).transpose().internal()
}

pub async fn copied(db: &impl ConnectionTrait, copy_id: &str) -> Result<Option<Copied>> {
    let value = read(db, &format!("{COPIED}{copy_id}")).await?;
    value.map(serde_json::from_value).transpose().internal()
}

/// By the ID of the service that runs the preview.
pub async fn all_copied(
    db: &impl ConnectionTrait,
    copy_ids: impl IntoIterator<Item = &str>,
) -> Result<BTreeMap<String, Copied>> {
    let keys = copy_ids.into_iter().map(|id| format!("{COPIED}{id}"));
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    rows.into_iter()
        .map(|row| {
            let id = row.key.trim_start_matches(COPIED).to_owned();
            Ok((id, serde_json::from_value(row.value.unwrap_or_default().0).internal()?))
        })
        .collect()
}

async fn save(tx: &WriteTx, copy_id: &str, copied: Option<&Copied>) -> Result<()> {
    write(tx, &format!("{COPIED}{copy_id}"), copied.map(|copied| json!(copied))).await
}

/// Refuses a deploy of a preview that has no data yet.
pub(super) async fn check_ready(db: &impl ConnectionTrait, copy_id: &str) -> Result<()> {
    match copied(db, copy_id).await? {
        None => Ok(()),
        // One can come later, and those of the project and team need no copy to reach the preview.
        Some(Copied { state: DataState::Ready, .. }) => match app_of(db, copy_id).await? {
            Some(app) => no_stores(db, &app).await,
            None => Ok(()),
        },
        Some(Copied { state: DataState::Waiting, .. }) => Err(Error::conflict(
            "This preview waits for its copy of the database. It is deployed when that is ready.",
        )),
        Some(Copied { reason, .. }) => Err(Error::conflict(format!(
            "This preview has no data, so it cannot run. {}",
            reason.unwrap_or_default()
        ))),
    }
}

/// The app that this is the preview of.
async fn app_of(db: &impl ConnectionTrait, copy_id: &str) -> Result<Option<Found>> {
    let copy = Found::find(db, copy_id).await?;
    let row = previews::Entity::find()
        .filter(previews::Column::EnvironmentId.eq(&copy.service.environment_id))
        .one(db)
        .await?;
    match row {
        Some(row) => Found::find(db, &row.service_id).await.map(Some),
        None => Ok(None),
    }
}

/// Refuses an env var from a secret store. Its value is read only at a deploy, so nobody can see
/// before whether it leads to the real database.
async fn no_stores(db: &impl ConnectionTrait, app: &Found) -> Result<()> {
    let place = &app.place;
    for (scope, id) in [
        (ScopeType::Service, &app.service.id),
        (ScopeType::Environment, &place.environment.id),
        (ScopeType::Project, &place.project.id),
        (ScopeType::Team, &place.project.team_id),
    ] {
        let var = vars::Entity::find()
            .filter(vars::Column::ScopeType.eq(scope))
            .filter(vars::Column::ScopeId.eq(id))
            .filter(vars::Column::ConnectionId.is_not_null())
            .order_by_asc(vars::Column::Name);
        if let Some(var) = var.one(db).await? {
            return Err(Error::conflict(format!(
                "The env var {} comes from a secret store. Podnest cannot see whether it leads to \
                 the real database, so previews with hidden data cannot use it.",
                var.name
            )));
        }
    }
    Ok(())
}

/// Says where the previews of an app get their data from. Without it, they have the env vars of the
/// app, with the login of its real database. It counts for previews that are made from now on.
#[derive(Serialize, Deserialize)]
pub struct SetPreviewData {
    pub service_id: String,
    pub data: Option<HiddenData>,
}

impl SetPreviewData {
    fn checked(&self) -> Result<Option<HiddenData>> {
        let Some(mut data) = self.data.clone() else { return Ok(None) };
        for (field, list) in [("keep", &mut data.keep), ("hide", &mut data.hide)] {
            if list.len() > MOST_COLUMNS {
                return Err(Error::invalid(field, "Give at most 200 columns."));
            }
            for name in list {
                *name = name.trim().to_owned();
                let length = name.chars().count();
                if length > LONGEST_COLUMN
                    || !name.contains('.')
                    || name.chars().any(char::is_control)
                {
                    let message = "Write each column as table.column, such as orders.status.";
                    return Err(Error::invalid(field, message));
                }
            }
        }
        Ok(Some(data))
    }
}

register_action!(SetPreviewData);

#[async_trait]
impl Action for SetPreviewData {
    const NAME: &'static str = "previews.set_data";
    const PERMISSION: &'static str = "services.update";
    // On, it gives data to everyone who can push. Off, new previews use the real database.
    const RISK: Risk = Risk::Risky;
    type Output = Option<HiddenData>;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    /// Each preview reads a backup, runs programs on a copy of it, and makes a database.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let app = self.target(tx).await?;
        let mut needs = vec![("databases.create".to_owned(), app)];
        let before = hidden_data(&**tx, &self.service_id).await?;
        for (data, new) in [(&self.data, true), (&before, false)] {
            let Some(data) = data else { continue };
            let source = match Found::find_active(&**tx, &data.database_id).await {
                Ok(source) => source.target(),
                // It may be gone by now, but then nobody can choose it any more.
                Err(Error::NotFound { .. }) if !new => continue,
                Err(error) => return Err(error),
            };
            for right in ["backups.restore", "databases.update"] {
                needs.push((right.to_owned(), source.clone()));
            }
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let app = Found::find_active(&**tx, &self.service_id).await?;
        if app.service.kind != ServiceKind::App {
            return Err(Error::conflict("Only apps can have previews."));
        }
        if app.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
        let before = hidden_data(&**tx, &self.service_id).await?;
        let after = self.checked()?;
        let mut warnings = Vec::new();
        if let Some(data) = &after {
            source_for(tx, &app, data).await?;
            if newest_backup(&**tx, &data.database_id).await?.is_none() {
                warnings.push(
                    "This database has no backup yet. Previews start only when there is one."
                        .to_owned(),
                );
            }
            warnings.push(
                "Everyone who can push to the repository can read the copies. Names, addresses, \
                 other texts and UUIDs are hidden. Numbers, times and the columns you list stay."
                    .to_owned(),
            );
            if let Err(problem) = no_stores(&**tx, &app).await {
                warnings.push(format!("No preview can start now. {}", problem.public_message()));
            }
            let others = others_beside(tx, &app, &data.database_id).await?;
            if !others.is_empty() {
                warnings.push(format!(
                    "Only one database is copied. If env vars of the app lead to another one, \
                     previews get its real login. Beside the app there is also: {}.",
                    others.join(", ")
                ));
            }
        } else if before.is_some() {
            warnings.push("New previews use the app's real database again.".to_owned());
        }
        if before != after {
            warnings.push(
                "Previews that are open now stay as they are. Close them to get new ones."
                    .to_owned(),
            );
        }
        Ok(Change { before: json!(before), after: json!(after), warnings })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Option<HiddenData>, Undo)> {
        let before = hidden_data(&**tx, &self.service_id).await?;
        let after = self.checked()?;
        let value = after.as_ref().map(|data| json!(data));
        write(tx, &format!("{FROM}{}", self.service_id), value).await?;
        let back = Self { service_id: self.service_id.clone(), data: before };
        let undo = Undo::Run { action: Self::NAME, args: json!(back), expects: json!(after) };
        Ok((after, undo))
    }
}

/// Tries again to give a preview its data, for example after the first backup was made.
#[derive(Serialize, Deserialize)]
pub struct RetryPreviewData {
    /// Of the preview.
    pub id: String,
}

register_action!(RetryPreviewData);

impl RetryPreviewData {
    async fn find(&self, tx: &WriteTx) -> Result<(previews::Model, Details, Found)> {
        let missing = || Error::not_found("preview");
        let row = previews::Entity::find_by_id(&self.id).one(&**tx).await?.ok_or_else(missing)?;
        let app = Found::find_active(&**tx, &row.service_id).await.map_err(|_| missing())?;
        let details = Details::find(&**tx, &row.id).await?;
        Ok((row, details, app))
    }
}

#[async_trait]
impl Action for RetryPreviewData {
    const NAME: &'static str = "previews.retry_data";
    const PERMISSION: &'static str = "services.update";
    // It deploys the preview afterwards.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (row, _, app) = self.find(tx).await?;
        Ok(app.place.target("preview", row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, details, _) = self.find(tx).await?;
        if row.closed_at.is_some() {
            return Err(Error::conflict("This preview is closed."));
        }
        let copied = copied(&**tx, &details.copy_id).await?;
        let waits = copied.is_some_and(|copied| copied.state != DataState::Ready);
        if !waits || is_queued(tx, &details.copy_id).await? {
            return Err(Error::conflict("There is nothing to try again."));
        }
        let shown = |state: DataState| json!({ "branch": row.branch, "data": state });
        Ok(Change {
            before: shown(DataState::Failed),
            after: shown(DataState::Waiting),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (_, details, app) = self.find(tx).await?;
        prepare(cx, tx, &app, &details, false).await?;
        // They name the new database.
        super::actions::copy_vars(cx, tx, &app, &details).await?;
        let reason = "It already started. Close the preview instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// The newest one that is worth trying. Those that failed their check are not.
pub async fn newest_backup(
    db: &impl ConnectionTrait,
    database_id: &str,
) -> Result<Option<backups::Model>> {
    let rows = backups::Entity::find()
        .filter(backups::Column::ServiceId.eq(database_id))
        .filter(backups::Column::State.eq(BackupState::Done))
        .filter(backups::Column::VerifyResult.is_null())
        .order_by_desc(backups::Column::Id);
    Ok(rows.one(db).await?)
}

/// The names of the other databases in the environment of an app.
async fn others_beside(tx: &WriteTx, app: &Found, database_id: &str) -> Result<Vec<String>> {
    let rows = services::Entity::find()
        .filter(services::Column::EnvironmentId.eq(&app.service.environment_id))
        .filter(services::Column::Kind.eq(ServiceKind::Database))
        .filter(services::Column::DeletedAt.is_null())
        .filter(services::Column::Id.ne(database_id))
        .order_by_asc(services::Column::Name);
    Ok(rows.all(&**tx).await?.into_iter().map(|row| row.name).collect())
}

/// Why this database cannot fill the previews of this app, if so.
async fn source_for(tx: &WriteTx, app: &Found, data: &HiddenData) -> Result<Login> {
    let source = Found::find_active(&**tx, &data.database_id).await?;
    if source.place.project.team_id != app.place.project.team_id
        || source.service.kind != ServiceKind::Database
    {
        return Err(Error::not_found("database"));
    }
    if source.service.server_id != app.service.server_id {
        return Err(Error::conflict("The app and its database are on different servers."));
    }
    let login = Login::of(tx, &source).await?;
    if !HIDEABLE.contains(&&*login.database.engine) {
        return Err(Error::conflict(
            "Podnest can hide the data of PostgreSQL, MySQL and MariaDB only.",
        ));
    }
    Ok(login)
}

/// Makes sure that a preview gets its data, and says whether it has all it needs to be deployed.
pub(super) async fn prepare(
    cx: &Cx,
    tx: &WriteTx,
    app: &Found,
    details: &Details,
    new: bool,
) -> Result<bool> {
    let copy_id = &details.copy_id;
    let old = copied(&**tx, copy_id).await?;
    let own = match old.as_ref().and_then(|old| old.database_id.as_ref()) {
        Some(id) => Found::find_active(&**tx, id).await.ok().map(|own| own.service.id),
        None => None,
    };
    let wanted = hidden_data(&**tx, &app.service.id).await?;
    if details.from_fork {
        // Also if it was no fork before.
        if let Some(id) = own {
            DeleteDatabase { id }.apply(cx, tx).await?;
        }
        save(tx, copy_id, None).await?;
        return Ok(true);
    }
    let stores = no_stores(&**tx, app).await;
    let from = match (&old, wanted) {
        // Open since before this was switched on.
        (None, _) if !new => return Ok(true),
        (Some(old), _) if own.is_some() && old.state == DataState::Ready && stores.is_ok() => {
            return Ok(true);
        }
        (_, Some(wanted)) => wanted,
        (Some(old), None) if own.is_some() => old.from.clone(),
        (_, None) => {
            save(tx, copy_id, None).await?;
            return Ok(true);
        }
    };
    let made = match own {
        own if stores.is_err() => {
            // Whoever tries again gets a new one.
            if let Some(id) = own {
                DeleteDatabase { id }.apply(cx, tx).await?;
            }
            stores.map(|()| String::new())
        }
        Some(id) => Ok(id),
        None => match like_the_real_one(cx, tx, app, &from, copy_id).await {
            // Over a limit there is no preview at all.
            Ok(new) => Ok(new.apply(cx, tx).await?.0.id),
            Err(error) => Err(error),
        },
    };
    let copied = match made {
        Ok(id) => Copied { from, database_id: Some(id), state: DataState::Waiting, reason: None },
        Err(error @ (Error::Conflict { .. } | Error::NotFound { .. })) => {
            let reason = Some(error.public_message());
            Copied { from, database_id: None, state: DataState::Failed, reason }
        }
        Err(error) => return Err(error),
    };
    save(tx, copy_id, Some(&copied)).await?;
    if copied.state == DataState::Waiting && !is_queued(tx, copy_id).await? {
        let job = DataJob {
            handler: DATA.to_owned(),
            copy_id: copy_id.clone(),
            trial: format!("{copy_id}-data"),
        };
        let job = NewJob {
            kind: JobKind::Verify,
            payload: json!(job),
            server_id: app.service.server_id.clone(),
            group_key: Some(group(copy_id)),
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
    }
    Ok(false)
}

async fn is_queued(tx: &WriteTx, copy_id: &str) -> Result<bool> {
    let open = jobs::Entity::find()
        .filter(jobs::Column::GroupKey.eq(group(copy_id)))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]));
    Ok(open.one(&**tx).await?.is_some())
}

/// The empty database of a preview, like the real one but with a password of its own.
async fn like_the_real_one(
    cx: &Cx,
    tx: &WriteTx,
    app: &Found,
    from: &HiddenData,
    copy_id: &str,
) -> Result<CreateDatabase> {
    source_for(tx, app, from).await?;
    let source = Found::find_active(&**tx, &from.database_id).await?;
    let login = Login::open(cx, tx, &source).await?;
    let mut renamed = Renamed::default();
    renamed.add(login.slug.clone(), format!("{}-", login.slug));
    let swap = Swap {
        source: source.service.id.clone(),
        own: None,
        renamed,
        old: login.old_ones(),
        new: Secret::default(),
    };
    if !swap.finds_any(cx, tx, app).await? {
        // Else the preview would run with whatever they lead to.
        return Err(Error::conflict(format!(
            "No env var of the app leads to the database {}.",
            source.service.name
        )));
    }
    let copy = Found::find_active(&**tx, copy_id).await?;
    CreateDatabase::new(NewDatabase {
        environment_id: copy.service.environment_id,
        server_id: source.service.server_id.clone(),
        name: source.service.name.clone(),
        engine: login.database.engine,
        version: Some(login.database.version),
        username: login.database.username,
        database_name: login.database.database_name,
        password: None,
        limits: Settings::read(&source.service)?.limits,
    })
}

/// `engine` is done with the data of a preview. `failed` says why it did not work.
pub async fn data_done(cx: &Cx, copy_id: &str, mut failed: Option<String>) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    let Some(mut copied) = copied(&*tx, copy_id).await? else { return Ok(()) };
    // Closed in the meantime.
    if copied.state != DataState::Waiting || Found::find_active(&*tx, copy_id).await.is_err() {
        return Ok(());
    }
    if let Some(app) = app_of(&*tx, copy_id).await?
        && let Err(problem) = no_stores(&*tx, &app).await
    {
        failed = failed.or(Some(problem.public_message()));
    }
    copied.state = if failed.is_some() { DataState::Failed } else { DataState::Ready };
    copied.reason = failed;
    if copied.state == DataState::Failed
        && let Some(id) = copied.database_id.take()
        && Found::find_active(&*tx, &id).await.is_ok()
    {
        // It may hold a part of the hidden data.
        DeleteDatabase { id }.apply(cx, &tx).await?;
    }
    save(&tx, copy_id, Some(&copied)).await?;
    if copied.state == DataState::Ready {
        deploy(cx, &tx, copy_id).await?;
    }
    tx.commit().await
}

/// How apps sign in to a database.
struct Login {
    slug: String,
    database: databases::Model,
    /// The one it has and, while it is being changed, the next one. Env vars can hold either.
    passwords: Vec<Secret>,
}

/// A password that the preview must not see.
struct Old {
    password: Secret,
    /// It is also a usual word here, such as the name of the user.
    is_word: bool,
}

impl Login {
    /// Without the passwords.
    async fn of(tx: &WriteTx, found: &Found) -> Result<Self> {
        let row = databases::Entity::find()
            .filter(databases::Column::ServiceId.eq(&found.service.id))
            .one(&**tx)
            .await?;
        let database = row.ok_or_else(|| Error::not_found("database"))?;
        Ok(Self { slug: found.service.slug.clone(), database, passwords: Vec::new() })
    }

    async fn open(cx: &Cx, tx: &WriteTx, found: &Found) -> Result<Self> {
        let mut login = Self::of(tx, found).await?;
        let row = &login.database;
        let place = password_place(&row.id);
        for sealed in [&row.password_sealed, &row.next_password_sealed].into_iter().flatten() {
            let plain = cx.secrets.open(sealed.as_str(), &place)?;
            login.passwords.push(Secret::from(String::from_utf8(plain).internal()?));
        }
        Ok(login)
    }

    fn old_ones(&self) -> Vec<Old> {
        let names = [&self.database.username, &self.database.database_name];
        let is_word = |password: &Secret| {
            let plain = password.expose();
            plain.chars().all(|c| c.is_ascii_lowercase())
                || names.iter().any(|name| name.as_deref() == Some(plain))
        };
        let old =
            |password: &Secret| Old { password: password.clone(), is_word: is_word(password) };
        self.passwords.iter().map(old).collect()
    }
}

/// How much of `text` is this password at its start, as it is or written as in an address or JSON.
fn written_at(password: &str, text: &str) -> Option<usize> {
    if text.starts_with(password) && !password.is_empty() {
        return Some(password.len());
    }
    let (text, mut at) = (text.as_bytes(), 0);
    for byte in password.bytes() {
        let rest = &text[at..];
        // Each program writes other characters this way.
        let code = format!("%{byte:02x}");
        at += match rest {
            _ if rest.get(..3).is_some_and(|rest| rest.eq_ignore_ascii_case(code.as_bytes())) => 3,
            [b'\\', next, ..] if *next == byte => 2,
            [first, ..] if *first == byte => 1,
            [b'+', ..] if byte == b' ' => 1,
            _ => return None,
        };
    }
    (at > 0).then_some(at)
}

/// Whether what stands between these two is certainly a password.
fn is_password(name: &str, before: &str, after: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let whole = before.is_empty() && after.is_empty();
    let before = before.to_ascii_lowercase();
    let set = ["password=", "pwd=", "pass=", "password\":\"", "password\": \"", "password: "];
    (whole && ["PASS", "PWD", "SECRET"].iter().any(|word| name.contains(word)))
        || (before.ends_with(':') && after.starts_with('@'))
        || set.iter().any(|start| before.ends_with(start))
}

/// Changes env vars that lead to the real database, so that they lead to the one of the preview.
pub(crate) struct Swap {
    /// The service of the real database.
    source: String,
    /// That of the preview's own one, once it is there.
    own: Option<String>,
    renamed: Renamed,
    old: Vec<Old>,
    new: Secret,
}

impl Swap {
    /// `None` if this preview has no database of its own.
    pub async fn find(cx: &Cx, tx: &WriteTx, copy_id: &str) -> Result<Option<Self>> {
        let Some(Copied { from, database_id: Some(own), .. }) = copied(&**tx, copy_id).await?
        else {
            return Ok(None);
        };
        // The real one may be in the bin or gone, and then its login is worth nothing.
        let Ok(source) = Found::find(&**tx, &from.database_id).await else { return Ok(None) };
        let source = Login::open(cx, tx, &source).await?;
        let login = Login::open(cx, tx, &Found::find(&**tx, &own).await?).await?;
        let mut renamed = Renamed::default();
        renamed.add(&*source.slug, login.slug);
        let new = login.passwords.last().cloned().unwrap_or_default();
        Ok(Some(Self {
            source: from.database_id,
            own: Some(own),
            renamed,
            old: source.old_ones(),
            new,
        }))
    }

    /// The same part of the preview's own database, for an env var that is connected to the real one.
    pub fn own_part(&self, var: &vars::Model) -> Option<env_vars::FromDatabase> {
        let from =
            env_vars::FromDatabase::of(var).filter(|from| from.database_id == self.source)?;
        Some(env_vars::FromDatabase { database_id: self.own.clone()?, part: from.part })
    }

    pub fn apply(&self, name: &str, value: &str) -> String {
        let value = self.renamed.apply(name, value);
        let mut done = String::with_capacity(value.len());
        let mut at = 0;
        while at < value.len() {
            let ends = self.old.iter().filter_map(|old| {
                let end = at + written_at(old.password.expose(), &value[at..])?;
                (!old.is_word || is_password(name, &value[..at], &value[end..])).then_some(end)
            });
            // One may be the start of the other.
            let end = ends.max();
            let next = value[at..].chars().next().map_or(1, char::len_utf8);
            done.push_str(if end.is_some() { self.new.expose() } else { &value[at..at + next] });
            at = end.unwrap_or(at + next);
        }
        done
    }

    /// Whether any env var of this app leads to the database.
    async fn finds_any(&self, cx: &Cx, tx: &WriteTx, app: &Found) -> Result<bool> {
        let mut vars = vars_of(tx, ScopeType::Service, &app.service.id).await?;
        vars.extend(vars_of(tx, ScopeType::Environment, &app.place.environment.id).await?);
        if vars.iter().any(|var| var.database_id.as_ref() == Some(&self.source)) {
            return Ok(true);
        }
        for var in vars {
            let Some(value) = env_vars::open(cx, &var)? else { continue };
            if self.apply(&var.name, value.expose()) != value.expose() {
                return Ok(true);
            }
        }
        Ok(!self.lead_there_from_above(cx, tx, app).await?.is_empty())
    }

    /// Env vars of the team and the project that lead to the real database. The preview needs its
    /// own value for each.
    pub async fn lead_there_from_above(
        &self,
        cx: &Cx,
        tx: &WriteTx,
        app: &Found,
    ) -> Result<Vec<vars::Model>> {
        let project = &app.place.project;
        let mut found = vars_of(tx, ScopeType::Project, &project.id).await?;
        let team = vars_of(tx, ScopeType::Team, &project.team_id).await?;
        let more: Vec<_> =
            team.into_iter().filter(|var| found.iter().all(|own| own.name != var.name)).collect();
        found.extend(more);
        let mut changed = Vec::new();
        for var in found {
            let Some(value) = env_vars::open(cx, &var)? else { continue };
            if self.apply(&var.name, value.expose()) != value.expose() {
                changed.push(var);
            }
        }
        Ok(changed)
    }
}
