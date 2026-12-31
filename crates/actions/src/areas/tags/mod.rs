//! Tags of a team, to find services by. They change nothing about how a service runs.

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{service_tags, services, tags, teams},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter, QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Action, Change, Cx, Ref, Risk, Target, Undo, areas::services::Found, register_action};

/// A tag shows on every service of the team, so it takes someone who may change all of them.
const PERMISSION: &str = "services.update";

/// Where a tag belongs, to check who may see or change it.
pub fn target(team_id: &str, id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "tag",
        id: Some(id.to_owned()),
    }
}

/// The tags of a service, by name.
pub async fn of_service(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<tags::Model>> {
    let links = service_tags::Entity::find().filter(service_tags::Column::ServiceId.eq(service_id));
    let ids: Vec<String> = links.all(db).await?.into_iter().map(|link| link.tag_id).collect();
    let tags = tags::Entity::find().filter(tags::Column::Id.is_in(ids));
    Ok(tags.order_by_asc(tags::Column::Name).all(db).await?)
}

#[derive(Serialize, Deserialize)]
pub struct CreateTag {
    id: String,
    pub team_id: String,
    pub name: String,
    /// Such as `#1f6feb`.
    pub color: String,
    /// Only used by undo, to give a deleted tag back to its services.
    service_ids: Vec<String>,
}

impl CreateTag {
    pub fn new(
        team_id: impl Into<String>,
        name: impl Into<String>,
        color: impl Into<String>,
    ) -> Self {
        Self {
            id: new_id("tag"),
            team_id: team_id.into(),
            name: name.into(),
            color: color.into(),
            service_ids: Vec::new(),
        }
    }
}

register_action!(CreateTag);

#[async_trait]
impl Action for CreateTag {
    const NAME: &'static str = "tags.create";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, &self.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if teams::Entity::find_by_id(&self.team_id).one(&**tx).await?.is_none() {
            return Err(Error::not_found("team"));
        }
        let after = json!({
            "name": free_name(tx, &self.team_id, &self.name, &self.id).await?,
            "color": color(&self.color)?,
        });
        Ok(Change { after, ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let row = tags::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            name: Set(free_name(tx, &self.team_id, &self.name, &self.id).await?),
            color: Set(color(&self.color)?),
        };
        tags::Entity::insert(row).exec_without_returning(&**tx).await?;
        // Some may be gone for good since.
        let there = services::Entity::find()
            .filter(services::Column::Id.is_in(&self.service_ids))
            .all(&**tx)
            .await?;
        for service in there {
            link(tx, &service.id, &self.id).await?;
        }
        let undo = Undo::Run {
            action: DeleteTag::NAME,
            args: json!({ "id": self.id }),
            expects: describe(&find(tx, &self.id).await?),
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Its name, its color, or both.
#[derive(Serialize, Deserialize)]
pub struct ChangeTag {
    pub id: String,
    pub name: Option<String>,
    pub color: Option<String>,
}

register_action!(ChangeTag);

#[async_trait]
impl Action for ChangeTag {
    const NAME: &'static str = "tags.change";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let tag = find(tx, &self.id).await?;
        Ok(target(&tag.team_id, &tag.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let tag = find(tx, &self.id).await?;
        let before = describe(&tag);
        let mut after = before.clone();
        if let Some(name) = &self.name {
            after["name"] = json!(free_name(tx, &tag.team_id, name, &tag.id).await?);
        }
        if let Some(new) = &self.color {
            after["color"] = json!(color(new)?);
        }
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let tag = find(tx, &self.id).await?;
        let args = json!({ "id": tag.id, "name": tag.name, "color": tag.color });
        let team_id = tag.team_id.clone();
        let mut row = tag.into_active_model();
        if let Some(name) = &self.name {
            row.name = Set(free_name(tx, &team_id, name, &self.id).await?);
        }
        if let Some(new) = &self.color {
            row.color = Set(color(new)?);
        }
        row.update(&**tx).await?;
        let expects = describe(&find(tx, &self.id).await?);
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}

/// Takes a tag away from all its services. The services stay as they are.
#[derive(Serialize, Deserialize)]
pub struct DeleteTag {
    pub id: String,
}

register_action!(DeleteTag);

#[async_trait]
impl Action for DeleteTag {
    const NAME: &'static str = "tags.delete";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let tag = find(tx, &self.id).await?;
        Ok(target(&tag.team_id, &tag.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = describe(&find(tx, &self.id).await?);
        let warnings = match self.services(tx).await?.len() {
            0 => Vec::new(),
            count => vec![format!("Services that lose this tag: {count}.")],
        };
        Ok(Change { before, after: Value::Null, warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let tag = find(tx, &self.id).await?;
        let args = json!({
            "id": tag.id,
            "team_id": tag.team_id,
            "name": tag.name,
            "color": tag.color,
            "service_ids": self.services(tx).await?,
        });
        service_tags::Entity::delete_many()
            .filter(service_tags::Column::TagId.eq(&*self.id))
            .exec(&**tx)
            .await?;
        tags::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let undo = Undo::Run { action: CreateTag::NAME, args, expects: Value::Null };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

impl DeleteTag {
    async fn services(&self, tx: &WriteTx) -> Result<Vec<String>> {
        let links = service_tags::Entity::find()
            .filter(service_tags::Column::TagId.eq(&*self.id))
            .order_by_asc(service_tags::Column::Id);
        Ok(links.all(&**tx).await?.into_iter().map(|link| link.service_id).collect())
    }
}

/// Gives a service exactly these tags.
#[derive(Serialize, Deserialize)]
pub struct SetServiceTags {
    pub service_id: String,
    pub tag_ids: BTreeSet<String>,
}

register_action!(SetServiceTags);

#[async_trait]
impl Action for SetServiceTags {
    const NAME: &'static str = "services.set_tags";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let team_id = Found::find_active(&**tx, &self.service_id).await?.place.project.team_id;
        let new = tags::Entity::find()
            .filter(tags::Column::Id.is_in(&self.tag_ids))
            .filter(tags::Column::TeamId.eq(team_id))
            .order_by_asc(tags::Column::Name)
            .all(&**tx)
            .await?;
        if new.len() != self.tag_ids.len() {
            return Err(Error::not_found("tag"));
        }
        let old = of_service(&**tx, &self.service_id).await?;
        let old: BTreeSet<String> = old.into_iter().map(|tag| tag.id).collect();
        let names: Vec<String> = new.into_iter().map(|tag| tag.name).collect();
        Ok(Change {
            before: json!({ "tag_ids": old }),
            after: json!({ "tag_ids": self.tag_ids, "names": names }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old: BTreeSet<String> =
            of_service(&**tx, &self.service_id).await?.into_iter().map(|tag| tag.id).collect();
        service_tags::Entity::delete_many()
            .filter(service_tags::Column::ServiceId.eq(&*self.service_id))
            .exec(&**tx)
            .await?;
        for id in &self.tag_ids {
            link(tx, &self.service_id, id).await?;
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "tag_ids": old }),
            expects: json!({ "tag_ids": self.tag_ids }),
        };
        Ok((Ref { id: self.service_id.clone() }, undo))
    }
}

async fn link(tx: &WriteTx, service_id: &str, tag_id: &str) -> Result<()> {
    let row = service_tags::ActiveModel {
        id: Set(new_id("stg")),
        service_id: Set(service_id.to_owned()),
        tag_id: Set(tag_id.to_owned()),
    };
    service_tags::Entity::insert(row).exec_without_returning(&**tx).await?;
    Ok(())
}

async fn find(tx: &WriteTx, id: &str) -> Result<tags::Model> {
    tags::Entity::find_by_id(id).one(&**tx).await?.ok_or_else(|| Error::not_found("tag"))
}

fn describe(tag: &tags::Model) -> Value {
    json!({ "name": tag.name, "color": tag.color })
}

/// Capitals do not make a name different, because people would mix them up.
async fn free_name(tx: &WriteTx, team_id: &str, name: &str, own_id: &str) -> Result<String> {
    let name = clean_name(name)?;
    let others = tags::Entity::find()
        .filter(tags::Column::TeamId.eq(team_id))
        .filter(tags::Column::Id.ne(own_id))
        .all(&**tx)
        .await?;
    if others.iter().any(|other| other.name.to_lowercase() == name.to_lowercase()) {
        return Err(Error::conflict(format!("There is already a tag \"{name}\".")));
    }
    Ok(name)
}

/// The dashboard puts it into the page, so nothing but a color may get through.
fn color(color: &str) -> Result<String> {
    let digits = color.strip_prefix('#').unwrap_or_default();
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::invalid("color", "Write the color like #1f6feb."));
    }
    Ok(color.to_ascii_lowercase())
}
