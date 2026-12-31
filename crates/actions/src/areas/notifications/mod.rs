//! Where a team's messages go, and sending them.

pub mod only;
mod send;

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::notification_targets,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, ModelTrait},
    values::{Json, Sealed},
};
use podnest_integrations::{notifications::Notifier, open_with, providers};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use send::{
    DEPLOY_LIVE, HANDLER, Payload, TestNotificationTarget, TestSent, enqueue, send, send_about,
};

use self::only::Chosen;
use crate::{Action, Change, Cx, Risk, Target, Undo, mark, register_action};

/// What a person filled in, by the field's id. In a change, empty removes a field.
pub type Fields = BTreeMap<String, Option<Secret>>;

#[derive(Debug, Serialize)]
pub struct TargetRef {
    pub id: String,
}

/// Adds a place that messages are sent to.
#[derive(Serialize, Deserialize)]
pub struct CreateNotificationTarget {
    id: String,
    pub team_id: String,
    pub provider: String,
    pub name: String,
    #[serde(with = "fields")]
    pub settings: Fields,
    pub events: Vec<String>,
    /// The IDs of the apps and projects that it hears about. Empty means the whole team.
    #[serde(default)]
    pub only: Vec<String>,
    /// Only for an undo: how these settings were sealed before. Sealing them anew would look like
    /// a newer change, and the change before could no longer be undone.
    #[serde(default)]
    sealed_before: Option<String>,
}

impl CreateNotificationTarget {
    pub fn new(
        team_id: String,
        provider: String,
        name: String,
        settings: Fields,
        events: Vec<String>,
        only: Vec<String>,
    ) -> Self {
        let id = new_id("ntt");
        Self { id, team_id, provider, name, settings, events, only, sealed_before: None }
    }
}

register_action!(CreateNotificationTarget);

#[async_trait]
impl Action for CreateNotificationTarget {
    const NAME: &'static str = "notifications.create";
    const PERMISSION: &'static str = "notifications.create";
    // From then on, messages about the team leave Podnest.
    const RISK: Risk = Risk::Risky;
    type Output = TargetRef;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target_of(&self.team_id, &self.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(self.chosen(tx).await?.into_iter().map(Chosen::need).collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_provider(&self.provider, &self.settings)?;
        check_events(&self.events)?;
        let mut after = json!({
            "name": clean_name(&self.name)?,
            "provider": self.provider,
            "events": self.events,
            "settings": shown(&self.provider, &self.settings),
        });
        let mut warnings = Vec::new();
        if !self.only.is_empty() {
            after["only"] = json!(only::tidy(&self.only));
            warnings.push(only::explain(&self.only, &self.chosen(tx).await?));
        }
        Ok(Change { after, warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(TargetRef, Undo)> {
        let row = notification_targets::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            provider: Set(self.provider.clone()),
            name: Set(clean_name(&self.name)?),
            settings_sealed: Set(seal(
                &cx.secrets,
                &self.id,
                &self.settings,
                self.sealed_before.as_deref(),
            )?),
            events: Set(Json(json!(self.events))),
        };
        let row = row.insert(&**tx).await?;
        let only = only::tidy(&self.only);
        only::save(tx, &self.id, &only).await?;
        let undo = Undo::Run {
            action: DeleteNotificationTarget::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&row, &only),
        };
        Ok((TargetRef { id: row.id }, undo))
    }
}

impl CreateNotificationTarget {
    async fn chosen(&self, tx: &WriteTx) -> Result<Vec<Chosen>> {
        only::chosen(tx, &self.team_id, &self.only, &[], self.sealed_before.is_some()).await
    }
}

/// Brings a deleted target back as it was. It has a name of its own, so that the bin finds it.
#[derive(Serialize, Deserialize)]
pub struct RestoreNotificationTarget(CreateNotificationTarget);

register_action!(RestoreNotificationTarget);

#[async_trait]
impl Action for RestoreNotificationTarget {
    const NAME: &'static str = "notifications.restore";
    const PERMISSION: &'static str = "notifications.delete";
    const RISK: Risk = Risk::Risky;
    type Output = TargetRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.0.target(tx).await
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.0.needs(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        self.0.preview(tx).await
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(TargetRef, Undo)> {
        self.0.apply(cx, tx).await
    }
}

/// Changes a target. What is empty stays as it is.
#[derive(Serialize, Deserialize)]
pub struct ChangeNotificationTarget {
    pub id: String,
    pub name: Option<String>,
    /// Only the fields that change.
    #[serde(with = "fields")]
    pub settings: Fields,
    pub events: Option<Vec<String>>,
    /// The IDs of the apps and projects that it hears about. An empty list means the whole team.
    #[serde(default)]
    pub only: Option<Vec<String>>,
    /// Only for an undo: how these settings were sealed before. Sealing them anew would look like
    /// a newer change, and the change before could no longer be undone.
    #[serde(default)]
    sealed_before: Option<String>,
}

impl ChangeNotificationTarget {
    pub fn new(
        id: String,
        name: Option<String>,
        settings: Fields,
        events: Option<Vec<String>>,
        only: Option<Vec<String>>,
    ) -> Self {
        Self { id, name, settings, events, only, sealed_before: None }
    }
}

register_action!(ChangeNotificationTarget);

#[async_trait]
impl Action for ChangeNotificationTarget {
    const NAME: &'static str = "notifications.change";
    const PERMISSION: &'static str = "notifications.update";
    const RISK: Risk = Risk::Risky;
    type Output = TargetRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target_of(&row.team_id, &row.id))
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let row = find(tx, &self.id).await?;
        let before = only::of(&**tx, &self.id).await?;
        Ok(self.chosen(tx, &row.team_id, &before).await?.into_iter().map(Chosen::need).collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let only = only::of(&**tx, &self.id).await?;
        let mut after = json!({});
        let mut warnings = Vec::new();
        if let Some(name) = &self.name {
            after["name"] = json!(clean_name(name)?);
        }
        if let Some(events) = &self.events {
            check_events(events)?;
            after["events"] = json!(events);
        }
        if !self.settings.is_empty() {
            after["changed_settings"] = json!(self.settings.keys().collect::<Vec<_>>());
            after["settings"] = shown(&row.provider, &self.settings);
        }
        if let Some(new) = &self.only {
            after["only"] = json!(only::tidy(new));
            let chosen = self.chosen(tx, &row.team_id, &only).await?;
            warnings.push(only::explain(new, &chosen));
        }
        Ok(Change { before: self.before(&row, &only), after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(TargetRef, Undo)> {
        let old = find(tx, &self.id).await?;
        let mut settings = read_settings(&cx.secrets, &old)?;
        let old_only = only::of(&**tx, &self.id).await?;
        let mut undo = Self {
            id: self.id.clone(),
            name: self.name.as_ref().map(|_| old.name.clone()),
            settings: Fields::new(),
            events: self.events.as_ref().map(|_| events_of(&old)),
            only: self.only.as_ref().map(|_| old_only.clone()),
            sealed_before: Some(old.settings_sealed.as_str().to_owned()),
        };
        let mut row = old.clone().into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(clean_name(name)?);
        }
        if let Some(events) = &self.events {
            row.events = Set(Json(json!(events)));
        }
        if !self.settings.is_empty() {
            self.check_secrets(&old.provider, &settings)?;
            for (field, value) in &self.settings {
                let before = match value {
                    Some(value) => settings.insert(field.clone(), Some(value.clone())),
                    None => settings.remove(field),
                };
                undo.settings.insert(field.clone(), before.flatten());
            }
            check_provider(&old.provider, &settings)?;
            row.settings_sealed =
                Set(seal(&cx.secrets, &old.id, &settings, self.sealed_before.as_deref())?);
        }
        let row = row.update(&**tx).await?;
        let only = self.only.as_deref().map_or(old_only, only::tidy);
        only::save(tx, &self.id, &only).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            expects: undo.before(&row, &only),
            args: serde_json::to_value(undo).internal()?,
        };
        Ok((TargetRef { id: row.id }, undo))
    }
}

impl ChangeNotificationTarget {
    async fn chosen(&self, tx: &WriteTx, team_id: &str, before: &[String]) -> Result<Vec<Chosen>> {
        let only = self.only.as_deref().unwrap_or_default();
        only::chosen(tx, team_id, only, before, self.sealed_before.is_some()).await
    }

    /// Whoever changes where messages go must know the secrets. Otherwise they could have a saved
    /// password sent to a server of their own.
    fn check_secrets(&self, provider: &str, saved: &Fields) -> Result<()> {
        let text = |value: Option<&Option<Secret>>| value?.as_ref().map(|v| v.expose().to_owned());
        let moves = self.settings.iter().any(|(field, value)| {
            !is_secret(provider, field) && text(Some(value)) != text(saved.get(field))
        });
        let missing = saved.iter().find(|(field, value)| {
            value.is_some() && is_secret(provider, field) && !self.settings.contains_key(*field)
        });
        match missing {
            Some((field, _)) if moves => Err(Error::invalid(
                field,
                format!("Fill in {field} again. A saved secret is not sent to a changed address."),
            )),
            _ => Ok(()),
        }
    }

    /// Only what this change touches, so that undo refuses exactly when that was changed since.
    fn before(&self, row: &notification_targets::Model, only: &[String]) -> Value {
        let mut before = json!({});
        if self.name.is_some() {
            before["name"] = json!(row.name);
        }
        if self.events.is_some() {
            before["events"] = row.events.0.clone();
        }
        if self.only.is_some() {
            before["only"] = json!(only);
        }
        if !self.settings.is_empty() {
            before["settings_mark"] = json!(mark(&row.settings_sealed));
        }
        before
    }
}

/// Removes a target. Messages that still wait for it are not sent.
#[derive(Serialize, Deserialize)]
pub struct DeleteNotificationTarget {
    pub id: String,
}

register_action!(DeleteNotificationTarget);

#[async_trait]
impl Action for DeleteNotificationTarget {
    const NAME: &'static str = "notifications.delete";
    const PERMISSION: &'static str = "notifications.delete";
    // The team may miss that its site is down.
    const RISK: Risk = Risk::Risky;
    type Output = TargetRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(|row| target_of(&row.team_id, &row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let row = find(tx, &self.id).await?;
        let before = describe(&row, &only::of(&**tx, &self.id).await?);
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(TargetRef, Undo)> {
        let row = find(tx, &self.id).await?;
        let again = CreateNotificationTarget {
            id: row.id.clone(),
            team_id: row.team_id.clone(),
            provider: row.provider.clone(),
            name: row.name.clone(),
            settings: read_settings(&cx.secrets, &row)?,
            events: events_of(&row),
            only: only::of(&**tx, &self.id).await?,
            sealed_before: Some(row.settings_sealed.as_str().to_owned()),
        };
        row.delete(&**tx).await?;
        only::save(tx, &self.id, &[]).await?;
        let undo = Undo::Run {
            action: RestoreNotificationTarget::NAME,
            args: serde_json::to_value(RestoreNotificationTarget(again)).internal()?,
            expects: Value::Null,
        };
        Ok((TargetRef { id: self.id.clone() }, undo))
    }
}

/// The opened settings of a target. `engine` needs them to send, and the API to show the fields
/// that are not secret.
pub fn read_settings(secrets: &SecretBox, row: &notification_targets::Model) -> Result<Fields> {
    let plain = secrets.open(row.settings_sealed.as_str(), &place(&row.id))?;
    serde_json::from_slice(&plain).internal()
}

/// Whether a field may never be shown. One that nobody knows any more may have been a secret.
pub fn is_secret(provider: &str, field: &str) -> bool {
    providers::<dyn Notifier>()
        .find(|known| known.id == provider)
        .and_then(|known| known.fields.iter().find(|known| known.id == field))
        .is_none_or(|field| field.secret)
}

/// The settings that are not secret, so that a person sees where messages would go.
fn shown(provider: &str, settings: &Fields) -> Value {
    let open = settings.iter().filter(|(field, _)| !is_secret(provider, field));
    open.map(|(field, value)| (field.clone(), json!(value.as_ref().map(Secret::expose)))).collect()
}

/// Opens the provider of a target. Only for the first team, the one that owns the install, does it
/// connect to private networks.
pub fn notifier(provider: &str, settings: Fields, first_team: bool) -> Result<Box<dyn Notifier>> {
    let settings = settings.into_iter().filter_map(|(field, value)| Some((field, value?)));
    open_with::<dyn Notifier>(provider, settings.collect(), first_team)
}

fn check_provider(provider: &str, settings: &Fields) -> Result<()> {
    // It only reads them, and connects nowhere.
    match notifier(provider, settings.clone(), false) {
        Ok(_) => Ok(()),
        Err(Error::NotFound { .. }) => {
            Err(Error::invalid("provider", format!("There is no provider {provider}.")))
        }
        Err(error) => Err(error),
    }
}

/// `*`, `site.*` or `site.down`. An empty list pauses a target.
fn check_events(events: &[String]) -> Result<()> {
    let is_word =
        |word: &str| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    let is_event = |event: &String| {
        event == "*"
            || event
                .split_once('.')
                .is_some_and(|(area, what)| is_word(area) && (what == "*" || is_word(what)))
    };
    match events.iter().find(|event| !is_event(event)) {
        None => Ok(()),
        Some(wrong) => Err(Error::invalid(
            "events",
            format!("\"{wrong}\" is not an event. Use one like site.down, site.* or *."),
        )),
    }
}

/// Uses the seal from before if it holds exactly these settings.
fn seal(secrets: &SecretBox, id: &str, settings: &Fields, before: Option<&str>) -> Result<Sealed> {
    let plain = fields::serialize(settings, serde_json::value::Serializer).internal()?;
    let plain = plain.to_string().into_bytes();
    if let Some(before) = before
        && secrets.open(before, &place(id)).is_ok_and(|old| old[..] == plain[..])
    {
        return Ok(before.to_owned().into());
    }
    Ok(secrets.seal(&plain, &place(id))?.into())
}

fn place(id: &str) -> String {
    format!("notification_targets:{id}")
}

async fn find(tx: &WriteTx, id: &str) -> Result<notification_targets::Model> {
    let row = notification_targets::Entity::find_by_id(id).one(&**tx).await?;
    row.ok_or_else(|| Error::not_found("notification target"))
}

pub fn target_of(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "notification target",
        id: Some(id.to_owned()),
    }
}

fn describe(row: &notification_targets::Model, only: &[String]) -> Value {
    let mut all = json!({
        "name": row.name,
        "provider": row.provider,
        "events": row.events.0,
        "settings_mark": mark(&row.settings_sealed),
    });
    // Left out for the whole team, so that undo steps from before this existed still work.
    if !only.is_empty() {
        all["only"] = json!(only);
    }
    all
}

pub fn events_of(row: &notification_targets::Model) -> Vec<String> {
    let events = row.events.0.as_array().into_iter().flatten();
    events.filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Keeps the real values. What it writes is always sealed right after.
mod fields {
    use std::collections::BTreeMap;

    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Fields;

    pub fn serialize<S: Serializer>(fields: &Fields, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(fields.iter().map(|(k, v)| (k, v.as_ref().map(Secret::expose))))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Fields, D::Error> {
        BTreeMap::deserialize(from)
    }
}
