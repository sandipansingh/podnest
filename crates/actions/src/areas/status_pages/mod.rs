//! Public status pages: which apps of a team work, for everyone on the internet.
//!
//! A new page is off. It shows only apps that a person chose, under the names they typed, and the
//! notes they wrote. Whoever may see a page's address may see all that is in [`StatusPage`], except
//! the IDs.

mod notes;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, clean_name, new_id, slug};
use podnest_db::{
    WriteTx,
    entities::{settings, teams},
    kinds::ServiceKind,
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, register_action};

pub use notes::{DeleteStatusNote, Note, NoteKind, WriteStatusNote};

/// A page shows apps of the whole team, so it takes someone who may change all of them.
const PERMISSION: &str = "services.update";

/// Each page has a row in `settings` with this and its address.
const KEY: &str = "status_page:";

pub const MOST_PAGES: usize = 20;
pub const MOST_APPS: usize = 50;
const LONGEST_ABOUT: usize = 500;

/// How many letters and digits nobody can choose. So nobody learns from "this is taken" which pages
/// other teams have.
const RANDOM: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusPage {
    pub team_id: String,
    /// What visitors read on top.
    pub name: String,
    pub about: String,
    /// While it is off, visitors get the same answer as for an address that does not exist.
    pub on: bool,
    pub apps: Vec<ShownApp>,
    /// The newest first.
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownApp {
    pub service_id: String,
    /// What visitors read, never taken from the service by itself.
    pub name: String,
}

/// Where a page belongs, to check who may see or change it.
pub fn target(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "status page",
        id: Some(id.to_owned()),
    }
}

/// `id` is also the page's address.
pub async fn read(db: &impl ConnectionTrait, id: &str) -> Result<Option<StatusPage>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key(id))).one(db).await?;
    row.and_then(|row| row.value).map(|value| parse(value.0)).transpose()
}

/// The pages of these teams, by ID.
pub async fn of_teams(
    db: &impl ConnectionTrait,
    team_ids: &[String],
) -> Result<Vec<(String, StatusPage)>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(KEY));
    let mut pages = Vec::new();
    for row in rows.all(db).await? {
        let (Some(id), Some(value)) = (row.key.strip_prefix(KEY), row.value) else { continue };
        let page = parse(value.0)?;
        if team_ids.contains(&page.team_id) {
            pages.push((id.to_owned(), page));
        }
    }
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(pages)
}

fn key(id: &str) -> String {
    format!("{KEY}{id}")
}

fn parse(value: Value) -> Result<StatusPage> {
    serde_json::from_value(value).internal()
}

async fn find(tx: &WriteTx, id: &str) -> Result<StatusPage> {
    read(&**tx, id).await?.ok_or_else(|| Error::not_found("status page"))
}

async fn save(tx: &WriteTx, id: &str, page: Option<&StatusPage>) -> Result<()> {
    settings::Entity::delete_many().filter(settings::Column::Key.eq(key(id))).exec(&**tx).await?;
    if let Some(page) = page {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key(id)),
            value: Set(Some(Json(serde_json::to_value(page).internal()?))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Everything but the notes, which have records of their own.
fn describe(page: &StatusPage) -> Value {
    json!({ "name": page.name, "about": page.about, "on": page.on, "apps": page.apps })
}

/// Line breaks are fine, other characters that cannot be shown are not.
fn clean_text(field: &str, text: &str, longest: usize) -> Result<String> {
    let text = text.trim().replace("\r\n", "\n");
    if text.chars().count() > longest {
        return Err(Error::invalid(field, format!("It is longer than {longest} characters.")));
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(Error::invalid(field, "It has a character that cannot be shown."));
    }
    Ok(text)
}

/// The apps as they are saved. Each one has to be a part of this team. One that the page shows
/// already may be in the bin, and leaves the page once it is gone for good.
async fn checked_apps(tx: &WriteTx, page: &StatusPage, apps: &[ShownApp]) -> Result<Vec<ShownApp>> {
    if apps.len() > MOST_APPS {
        let message = format!("A status page shows at most {MOST_APPS} apps.");
        return Err(Error::invalid("apps", message));
    }
    let mut checked: Vec<ShownApp> = Vec::new();
    for app in apps {
        let found = if page.apps.iter().any(|old| old.service_id == app.service_id) {
            match Found::find(&**tx, &app.service_id).await {
                Err(Error::NotFound { .. }) => continue,
                found => found?,
            }
        } else {
            Found::find_active(&**tx, &app.service_id).await?
        };
        if found.place.project.team_id != page.team_id {
            return Err(Error::not_found("service"));
        }
        if found.service.kind == ServiceKind::Database {
            return Err(Error::conflict("Databases are not measured, so no page can show them."));
        }
        if checked.iter().any(|other| other.service_id == app.service_id) {
            return Err(Error::invalid("apps", "An app is in the list twice."));
        }
        checked.push(ShownApp { service_id: app.service_id.clone(), name: clean_name(&app.name)? });
    }
    Ok(checked)
}

async fn check_team(tx: &WriteTx, team_id: &str) -> Result<()> {
    if teams::Entity::find_by_id(team_id).one(&**tx).await?.is_none() {
        return Err(Error::not_found("team"));
    }
    if of_teams(&**tx, &[team_id.to_owned()]).await?.len() >= MOST_PAGES {
        let message = format!("A team can have at most {MOST_PAGES} status pages.");
        return Err(Error::conflict(message));
    }
    Ok(())
}

/// Makes an empty page that is still off.
#[derive(Serialize, Deserialize)]
pub struct CreateStatusPage {
    id: String,
    pub team_id: String,
    pub name: String,
}

impl CreateStatusPage {
    pub fn new(team_id: impl Into<String>, name: impl Into<String>) -> Result<Self> {
        let name = name.into();
        let mut bytes = [0; RANDOM];
        getrandom::fill(&mut bytes).internal()?;
        const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
        let end: String =
            bytes.iter().map(|byte| char::from(LETTERS[usize::from(byte % 32)])).collect();
        let start = slug(&name, |_| false);
        Ok(Self { id: format!("{start}-{end}"), team_id: team_id.into(), name })
    }
}

register_action!(CreateStatusPage);

#[async_trait]
impl Action for CreateStatusPage {
    const NAME: &'static str = "status_pages.create";
    const PERMISSION: &'static str = PERMISSION;
    // It is off, so nobody sees it yet.
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_team(tx, &self.team_id).await?;
        Ok(Change { after: json!({ "name": clean_name(&self.name)? }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let page = StatusPage {
            team_id: self.team_id.clone(),
            name: clean_name(&self.name)?,
            about: String::new(),
            on: false,
            apps: Vec::new(),
            notes: Vec::new(),
        };
        save(tx, &self.id, Some(&page)).await?;
        let undo = Undo::Run {
            action: DeleteStatusPage::NAME,
            args: json!({ "id": self.id }),
            expects: whole(&page),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Changes what visitors see, or whether they see anything. What is missing stays.
#[derive(Default, Serialize, Deserialize)]
pub struct ChangeStatusPage {
    pub id: String,
    pub name: Option<String>,
    pub about: Option<String>,
    pub on: Option<bool>,
    /// All of them, in the order of the page.
    pub apps: Option<Vec<ShownApp>>,
}

register_action!(ChangeStatusPage);

impl ChangeStatusPage {
    async fn changed(&self, tx: &WriteTx, mut page: StatusPage) -> Result<StatusPage> {
        if let Some(name) = &self.name {
            page.name = clean_name(name)?;
        }
        if let Some(about) = &self.about {
            page.about = clean_text("about", about, LONGEST_ABOUT)?;
        }
        if let Some(on) = self.on {
            page.on = on;
        }
        if let Some(apps) = &self.apps {
            page.apps = checked_apps(tx, &page, apps).await?;
        }
        Ok(page)
    }
}

#[async_trait]
impl Action for ChangeStatusPage {
    const NAME: &'static str = "status_pages.change";
    const PERMISSION: &'static str = PERMISSION;
    // It shows something about the team's apps to the whole internet.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(tx, &self.id).await?.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let page = find(tx, &self.id).await?;
        let before = describe(&page);
        let page = self.changed(tx, page).await?;
        let warnings = if page.on {
            vec!["Everyone on the internet who has the address can see this page.".to_owned()]
        } else {
            Vec::new()
        };
        Ok(Change { before, after: describe(&page), warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        let new = self.changed(tx, old.clone()).await?;
        save(tx, &self.id, Some(&new)).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({
                "id": self.id,
                "name": self.name.as_ref().map(|_| &old.name),
                "about": self.about.as_ref().map(|_| &old.about),
                "on": self.on.map(|_| old.on),
                "apps": self.apps.as_ref().map(|_| &old.apps),
            }),
            expects: describe(&new),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Deletes a page with its notes. The apps stay as they are.
#[derive(Serialize, Deserialize)]
pub struct DeleteStatusPage {
    pub id: String,
}

register_action!(DeleteStatusPage);

/// With the notes, so that an undo is refused if somebody wrote one since.
fn whole(page: &StatusPage) -> Value {
    let mut all = describe(page);
    all["notes"] = json!(page.notes);
    all
}

#[async_trait]
impl Action for DeleteStatusPage {
    const NAME: &'static str = "status_pages.delete";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(target(&find(tx, &self.id).await?.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = whole(&find(tx, &self.id).await?);
        Ok(Change { before, after: Value::Null, warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let page = find(tx, &self.id).await?;
        save(tx, &self.id, None).await?;
        let undo = Undo::Run {
            action: RestoreStatusPage::NAME,
            args: json!({ "id": self.id, "page": page }),
            expects: Value::Null,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Puts a deleted page back at its old address. Only made by undo.
#[derive(Serialize, Deserialize)]
pub struct RestoreStatusPage {
    id: String,
    page: StatusPage,
}

register_action!(RestoreStatusPage);

#[async_trait]
impl Action for RestoreStatusPage {
    const NAME: &'static str = "status_pages.restore";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.page.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        check_team(tx, &self.page.team_id).await?;
        Ok(Change { after: whole(&self.page), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        save(tx, &self.id, Some(&self.page)).await?;
        let undo = Undo::Run {
            action: DeleteStatusPage::NAME,
            args: json!({ "id": self.id }),
            expects: whole(&self.page),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
