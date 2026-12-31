//! Newer versions of the images that apps run, such as a repaired `ghost:6`.
//!
//! A person switches it on for one app: only tell, or also update at an hour they choose. `engine`
//! asks the registry and saves here what it saw. For everything else nothing runs.

#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{services, settings},
    kinds::{ServiceKind, SourceKind},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder,
        sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use utoipa::ToSchema;

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        crons::Schedule,
        deploys::is_stopped,
        services::{Found, SourceSpec},
        volumes::beside_folders,
    },
    register_action,
};

pub const HOUR_MS: i64 = 60 * 60 * 1000;
#[cfg(test)]
const DAY_MS: i64 = 24 * HOUR_MS;

/// Where the choice for an app is in `settings`, followed by the ID of the service. It is not in
/// `services.settings`, so that a copy or a preview of an app does not update itself too.
const WANTED: &str = "image_updates:";
/// The same for what `engine` saw.
const SEEN: &str = "image_seen:";
/// More versions than this are not remembered.
const MOST_KNOWN: usize = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ImageUpdateMode)]
pub enum Mode {
    #[default]
    Off,
    /// Only a message.
    Tell,
    /// A deploy at the chosen hour.
    Auto,
}

/// What a person chose.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanted {
    pub mode: Mode,
    /// From 0 to 23. Only for `Auto`, as the time zone.
    pub hour: Option<u32>,
    pub time_zone: Option<String>,
}

impl Wanted {
    /// When the chosen hour comes next, in milliseconds.
    pub fn next(&self, now_ms: i64) -> Result<Option<i64>> {
        if self.mode != Mode::Auto {
            return Ok(None);
        }
        let hour = self.hour.filter(|hour| *hour < 24);
        let hour = hour.ok_or_else(|| Error::invalid("hour", "Choose an hour from 0 to 23."))?;
        let zone = self.time_zone.as_deref().unwrap_or_default();
        Ok(Schedule::parse(&format!("0 {hour} * * *"), zone)?.after(now_ms))
    }
}

/// Which image a deploy got.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub deploy_id: String,
    /// The name that it was asked for with.
    pub image: String,
    pub digest: String,
    /// The registry was asked for this deploy. Otherwise it is only what the registry had when
    /// Podnest first looked, and the app can be older than that.
    pub sure: bool,
}

/// A deploy that `engine` started, until it has ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Updating {
    pub deploy_id: String,
    pub image: String,
}

/// What `engine` saw. A version is a digest, or for a one-click service its number.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    /// When it looks again.
    pub look_at: i64,
    /// When it updates by itself.
    pub update_at: Option<i64>,
    pub looked_at: Option<i64>,
    /// The image that `newest` belongs to.
    pub image: String,
    pub newest: Option<String>,
    /// Why the last look found nothing out. For people.
    pub problem: Option<String>,
    /// The live deploy at the last look. When another one is live, it looks at once.
    pub live: Option<String>,
    /// The oldest first.
    pub known: Vec<Known>,
    /// The version that the team was told about.
    pub told: Option<String>,
    /// The version that was last deployed by itself. It is not tried twice.
    pub tried: Option<String>,
    pub updating: Option<Updating>,
}

impl Seen {
    pub fn of(&self, deploy_id: &str) -> Option<&Known> {
        self.known.iter().find(|known| known.deploy_id == deploy_id)
    }

    pub fn learn(&mut self, new: Known) {
        self.known.retain(|known| known.deploy_id != new.deploy_id);
        self.known.push(new);
        let extra = self.known.len().saturating_sub(MOST_KNOWN);
        self.known.drain(..extra);
    }
}

/// How what runs compares with what the registry has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ImageUpdateState)]
pub enum State {
    /// Podnest has not looked yet, or nothing is live.
    Unknown,
    /// Nothing newer came since Podnest looks. The app may be older than that.
    NothingNewer,
    Newest,
    Newer,
}

/// `newest` belongs to the image that is live, or it says nothing about it.
pub fn state(service: &services::Model, seen: &Seen) -> State {
    let (Some(live), Some(newest)) = (&service.live_deploy_id, &seen.newest) else {
        return State::Unknown;
    };
    if service.kind == ServiceKind::Template {
        let same = service.version.as_ref() == Some(newest);
        return if same { State::Newest } else { State::Newer };
    }
    match seen.of(live) {
        Some(known) if known.image != seen.image => State::Unknown,
        Some(known) if known.digest != *newest => State::Newer,
        Some(known) if known.sure => State::Newest,
        Some(_) => State::NothingNewer,
        None => State::Unknown,
    }
}

/// Why an app does not update by itself right now, although a person switched it on. For people.
pub async fn held_back(
    db: &impl ConnectionTrait,
    service: &services::Model,
    seen: &Seen,
) -> Result<Option<&'static str>> {
    let Some(live) = &service.live_deploy_id else {
        return Ok(Some("Nothing is live yet. Deploy the app once."));
    };
    if service.auto_deploy_paused_at.is_some() {
        return Ok(Some("Automatic deploys of this app are paused."));
    }
    if is_stopped(db, &service.id).await? {
        return Ok(Some("The app is stopped."));
    }
    let repo = SourceSpec::find(db, &service.id).await?.and_then(|source| source.repo);
    if seen.of(live).is_some_and(|known| Some(&known.image) != repo.as_ref()) {
        return Ok(Some("The image was changed. Deploy that change first."));
    }
    Ok(None)
}

pub async fn wanted(db: &impl ConnectionTrait, service_id: &str) -> Result<Wanted> {
    get(db, WANTED, service_id).await
}

pub async fn seen(db: &impl ConnectionTrait, service_id: &str) -> Result<Seen> {
    get(db, SEEN, service_id).await
}

/// The services where a person switched it on, by their ID.
pub async fn all(db: &impl ConnectionTrait) -> Result<Vec<(String, Wanted)>> {
    let rows = settings::Entity::find()
        .filter(settings::Column::Key.starts_with(WANTED))
        .order_by_asc(settings::Column::Key)
        .all(db)
        .await?;
    rows.into_iter()
        .filter_map(|row| Some((row.key.strip_prefix(WANTED)?.to_owned(), row.value?)))
        .map(|(id, value)| Ok((id, serde_json::from_value(value.0).internal()?)))
        .collect()
}

/// Only for `engine`. Does nothing if a person has switched it off in the meantime.
pub async fn save_seen(
    tx: &WriteTx,
    service_id: &str,
    change: impl FnOnce(&mut Seen) + Send,
) -> Result<()> {
    if wanted(&**tx, service_id).await?.mode == Mode::Off {
        return Ok(());
    }
    let mut seen = seen(&**tx, service_id).await?;
    change(&mut seen);
    put(tx, SEEN, service_id, &seen).await
}

/// Forgets a service that does not exist any more.
pub async fn forget(tx: &WriteTx, service_id: &str) -> Result<()> {
    remove(tx, WANTED, service_id).await?;
    remove(tx, SEEN, service_id).await
}

async fn get<T: DeserializeOwned + Default>(
    db: &impl ConnectionTrait,
    place: &str,
    id: &str,
) -> Result<T> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(format!("{place}{id}")));
    let value = row.one(db).await?.and_then(|row| row.value);
    value.map_or_else(|| Ok(T::default()), |value| serde_json::from_value(value.0).internal())
}

async fn put<T: Serialize>(tx: &WriteTx, place: &str, id: &str, value: &T) -> Result<()> {
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(format!("{place}{id}")),
        value: Set(Some(Json(serde_json::to_value(value).internal()?))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&**tx)
    .await?;
    Ok(())
}

async fn remove(tx: &WriteTx, place: &str, id: &str) -> Result<()> {
    let row =
        settings::Entity::delete_many().filter(settings::Column::Key.eq(format!("{place}{id}")));
    row.exec(&**tx).await?;
    Ok(())
}

/// Why nothing can look for newer versions of a service. For people.
pub async fn why_not(db: &impl ConnectionTrait, found: &Found) -> Result<Option<&'static str>> {
    match found.service.kind {
        ServiceKind::Template => return Ok(None),
        ServiceKind::App => {}
        _ => {
            return Ok(Some("Podnest looks for newer images of apps and one-click services only."));
        }
    }
    let source = SourceSpec::find(db, &found.service.id).await?;
    let source = source.filter(|source| source.kind == SourceKind::Image);
    Ok(match source.and_then(|source| source.repo) {
        None => Some("This app is not made from a ready-made image."),
        Some(image) if image.contains('@') => Some(
            "The name of this image holds its exact version, so it never changes. Write it like \
             ghost:6 to get newer ones.",
        ),
        Some(_) => None,
    })
}

/// Says whether Podnest looks for newer versions of an app's image, and what it does then.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangeImageUpdates {
    pub service_id: String,
    pub wanted: Wanted,
}

register_action!(ChangeImageUpdates);

#[async_trait]
impl Action for ChangeImageUpdates {
    const NAME: &'static str = "image_updates.change";
    const PERMISSION: &'static str = "services.update";
    // Whoever publishes the image then decides what runs, with the app's secrets.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        if self.wanted.mode != Mode::Auto {
            return Ok(Vec::new());
        }
        let mut needs = vec![("deploys.create".to_owned(), self.target(tx).await?)];
        needs.extend(beside_folders(tx, &self.service_id).await?);
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let mut warnings = Vec::new();
        if self.wanted.mode != Mode::Off
            && let Some(why) = why_not(&**tx, &found).await?
        {
            return Err(Error::conflict(why));
        }
        if self.wanted.mode == Mode::Auto {
            if found.service.kind == ServiceKind::Template {
                return Err(Error::conflict(
                    "One-click services do not update by themselves yet, because they are offline \
                     for a moment. Choose a message instead.",
                ));
            }
            // Refuses a wrong hour or time zone.
            self.wanted.next(0)?;
            warnings.push(
                "Whoever publishes the image decides what runs in this app. Each update is a \
                 deploy, so it also takes along what was saved since the last one."
                    .to_owned(),
            );
        }
        Ok(Change {
            before: json!(wanted(&**tx, &self.service_id).await?),
            after: json!(self.wanted),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (id, now) = (&self.service_id, cx.clock.now_ms());
        let before = wanted(&**tx, id).await?;
        if self.wanted.mode == Mode::Off {
            forget(tx, id).await?;
        } else {
            put(tx, WANTED, id, &self.wanted).await?;
            let update_at = self.wanted.next(now)?;
            save_seen(tx, id, |seen| (seen.look_at, seen.update_at) = (now, update_at)).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": id, "wanted": before }),
            expects: json!(self.wanted),
        };
        Ok((Ref { id: id.clone() }, undo))
    }
}
