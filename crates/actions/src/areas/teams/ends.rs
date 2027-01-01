//! Access that ends by itself, such as for a freelancer until Friday.
//!
//! `Access::load` does not count a role from its last moment on. What is here only tidies up
//! afterwards and tells the team, so nothing depends on when it runs.

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{members, scim_users, teams, users},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
        PaginatorTrait, QueryFilter,
    },
};
use podnest_integrations::notifications::{Level, Notice};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    members::{Membership, RestoreMember, find, leave},
    undo_with,
};
use crate::{
    Action, Actor, Change, Cx, Ref, Risk, Target, Undo, areas::notifications, register_action, run,
};

/// How long before the end the team hears about it.
pub const TOLD_BEFORE_MS: i64 = 3 * 24 * 60 * 60 * 1000;

/// Only if there is one, so that what was saved before ends existed still looks the same to undo.
pub(super) fn show(shown: &mut Value, ends_at: Option<i64>) {
    if let Some(end) = ends_at {
        shown["ends_at"] = json!(end);
    }
}

pub(super) fn check_is_ahead(ends_at: Option<i64>, cx: &Cx) -> Result<()> {
    if ends_at.is_some_and(|end| end <= cx.clock.now_ms()) {
        return Err(Error::invalid("ends_at", "This time is over. Choose a later one."));
    }
    Ok(())
}

/// Rows whose access has no end, or one that is still to come.
pub fn still_ahead(column: impl ColumnTrait, now_ms: i64) -> Condition {
    Condition::any().add(column.is_null()).add(column.gt(now_ms))
}

/// The company puts its people into the team again and again, and knows of no end.
pub(super) async fn check_not_synced(tx: &WriteTx, new: &Membership) -> Result<()> {
    if new.ends_at.is_some() && is_synced(tx, &new.team_id, &new.user_id).await? {
        let message = "Your company's user sync manages this person. Let their access end there.";
        return Err(Error::invalid("ends_at", message));
    }
    Ok(())
}

async fn is_synced(tx: &WriteTx, team_id: &str, user_id: &str) -> Result<bool> {
    let sent = scim_users::Entity::find()
        .filter(scim_users::Column::TeamId.eq(team_id))
        .filter(scim_users::Column::UserId.eq(user_id));
    Ok(sent.count(&**tx).await? > 0)
}

/// Removes a role that is over and tells the team. Podnest does it by itself; no route makes it.
#[derive(Serialize, Deserialize)]
struct EndMember {
    id: String,
}

register_action!(EndMember);

#[async_trait]
impl Action for EndMember {
    const NAME: &'static str = "members.end";
    const PERMISSION: &'static str = "members.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let before = find(tx, &self.id).await?.describe(tx).await?;
        Ok(Change { before, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let old = find(tx, &self.id).await?;
        // Somebody may just have chosen a later one.
        if old.ends_at.is_none_or(|end| end > cx.clock.now_ms()) {
            return Err(Error::conflict("This access has not ended."));
        }
        leave(tx, &old).await?;
        tell(cx, tx, &old, "access.ended", |name, team| {
            let title = format!("The access of {name} to {team} has ended");
            (title, "It was set to end by itself. Undo it in the history to give it back.".into())
        })
        .await?;
        // With the old end, it would be over again at once.
        let back = RestoreMember(Membership { ends_at: None, ..old });
        Ok((Ref { id: self.id.clone() }, undo_with(RestoreMember::NAME, &back, Value::Null)?))
    }
}

/// Removes what is over and tells teams what ends soon.
pub async fn tidy(cx: &Cx) -> Result<()> {
    let now = cx.clock.now_ms();
    let soon = members::Entity::find()
        .filter(members::Column::EndsAt.lte(now + TOLD_BEFORE_MS))
        .all(cx.db.read())
        .await?;
    let mut failed = None;
    for row in soon {
        // One that fails must not hold up the others.
        if let Err(error) = look_at(cx, row, now).await {
            failed = Some(error);
        }
    }
    failed.map_or(Ok(()), Err)
}

async fn look_at(cx: &Cx, row: members::Model, now: i64) -> Result<()> {
    if row.ends_at.is_some_and(|end| end <= now) {
        let tx = cx.db.begin_write().await?;
        let synced = is_synced(&tx, &row.team_id, &row.user_id).await?;
        drop(tx);
        // Without the row, the sync would take them for somebody new and let them in again.
        if !synced {
            run(cx, &Actor::system("access ends"), EndMember { id: row.id }).await?;
        }
        return Ok(());
    }
    if row.end_told_at.is_some() {
        return Ok(());
    }
    let tx = cx.db.begin_write().await?;
    let same = members::Entity::find_by_id(&*row.id).one(&*tx).await?;
    if same.as_ref() != Some(&row) {
        return Ok(()); // It was just changed. The next look sees it.
    }
    let member = Membership::from(row.clone());
    tell(cx, &tx, &member, "access.ending", |name, team| {
        let title = format!("The access of {name} to {team} ends in less than 3 days");
        (title, "Change the last day on the page of the team if they need it for longer.".into())
    })
    .await?;
    let mut row = row.into_active_model();
    row.end_told_at = Set(Some(now));
    row.update(&*tx).await?;
    tx.commit().await
}

async fn tell(
    cx: &Cx,
    tx: &WriteTx,
    member: &Membership,
    event: &str,
    words: impl Fn(&str, &str) -> (String, String),
) -> Result<()> {
    let user = users::Entity::find_by_id(&*member.user_id).one(&**tx).await?;
    let team = teams::Entity::find_by_id(&*member.team_id).one(&**tx).await?;
    let (Some(user), Some(team)) = (user, team) else { return Ok(()) };
    let (title, text) = words(&user.name, &team.name);
    let notice = Notice {
        event: event.to_owned(),
        level: Level::Info,
        title,
        text,
        facts: Vec::new(),
        url: None,
        at_ms: cx.clock.now_ms(),
    };
    notifications::send(tx, &*cx.clock, &team.id, &notice).await
}
