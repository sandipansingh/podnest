//! How long people stay signed in. For the whole install.

use async_trait::async_trait;
use podnest_core::{Error, Result, created_at_ms, new_id};
use podnest_db::{
    WriteTx,
    entities::{sessions, settings},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait,
        IntoActiveModel, QueryFilter,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, Risk, Target, Undo, instance_team, register_action};

const KEY: &str = "sign_in_days";
pub const CHOICES: [i64; 4] = [1, 7, 30, 90];
const USUAL: i64 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

pub async fn sign_in_days(db: &impl ConnectionTrait) -> Result<i64> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(KEY)).one(db).await?;
    let days = row.and_then(|row| row.value).and_then(|value| value.0.as_i64());
    Ok(days.filter(|days| CHOICES.contains(days)).unwrap_or(USUAL))
}

pub async fn sign_in_lasts_ms(db: &impl ConnectionTrait) -> Result<i64> {
    Ok(sign_in_days(db).await? * DAY_MS)
}

/// When the person signed in. Never from `expires_at`, because the setting may have been another one
/// then. A session with an odd ID counts as very old.
pub fn signed_in_at(session: &sessions::Model) -> i64 {
    created_at_ms(&session.id).unwrap_or_default()
}

pub async fn sign_in_days_target(db: &impl ConnectionTrait) -> Result<Target> {
    Ok(Target {
        team_id: instance_team(db).await?,
        project_id: None,
        environment_id: None,
        kind: "setting",
        id: Some(KEY.to_owned()),
    })
}

/// Chooses how long a sign-in lasts. A shorter time also counts for those who are signed in now, a
/// longer one only from their next sign-in on.
#[derive(Serialize, Deserialize)]
pub struct SetSignInDays {
    pub days: i64,
}

register_action!(SetSignInDays);

impl SetSignInDays {
    /// Those that would go on for longer than this from when they began.
    async fn too_long(&self, tx: &WriteTx) -> Result<Vec<(sessions::Model, i64)>> {
        let all = sessions::Entity::find().all(&**tx).await?.into_iter();
        let ends = |session: &sessions::Model| signed_in_at(session) + self.days * DAY_MS;
        let all = all.map(|session| {
            let ends = ends(&session);
            (session, ends)
        });
        Ok(all.filter(|(session, ends)| session.expires_at > *ends).collect())
    }
}

#[async_trait]
impl Action for SetSignInDays {
    const NAME: &'static str = "sign_in_days.set";
    const PERMISSION: &'static str = "settings.update";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        sign_in_days_target(&**tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if !CHOICES.contains(&self.days) {
            return Err(Error::invalid("days", "Choose 1, 7, 30 or 90 days."));
        }
        let before = sign_in_days(&**tx).await?;
        let mut warnings = Vec::new();
        if self.days < before {
            warnings.push(
                "Who signed in longer ago than that is signed out now. That can be you too."
                    .to_owned(),
            );
        }
        Ok(Change { before: json!(before), after: json!(self.days), warnings })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let before = sign_in_days(&**tx).await?;
        settings::Entity::delete_many().filter(settings::Column::Key.eq(KEY)).exec(&**tx).await?;
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(KEY.to_owned()),
            value: Set(Some(Json(json!(self.days)))),
            value_sealed: Set(None),
        })
        .exec_without_returning(&**tx)
        .await?;
        for (session, ends) in self.too_long(tx).await? {
            let mut session = session.into_active_model();
            session.expires_at = Set(ends);
            session.update(&**tx).await?;
        }
        let args = json!({ "days": before });
        Ok(((), Undo::Run { action: Self::NAME, args, expects: json!(self.days) }))
    }
}
