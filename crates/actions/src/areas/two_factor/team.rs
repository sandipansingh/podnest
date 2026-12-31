//! A team where everyone needs two-factor codes.
//!
//! Whoever has none still signs in, but reaches nothing of the team until they have set them up:
//! [`crate::Access`] leaves the team out. So it holds for sessions, API keys, the login gate and
//! everything else that asks for a permission, and nobody can be locked out for good.
//!
//! The rule is a row in `settings`. Without it, nothing is asked for.

use async_trait::async_trait;
use podnest_core::{Error, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{linked_accounts, members, sessions, settings, teams, users},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::IntoCondition,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Action, Change, Cx, ROLE_OWNER, Ref, Risk, Target, Undo, register_action};

fn key(team_id: &str) -> String {
    format!("two_factor.required:{team_id}")
}

/// Which of these teams require codes.
pub async fn requiring(db: &impl ConnectionTrait, team_ids: &[String]) -> Result<Vec<String>> {
    let keys = team_ids.iter().map(|id| key(id));
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    let on = |id: &&String| rows.iter().any(|row| row.key == key(id));
    Ok(team_ids.iter().filter(on).cloned().collect())
}

/// The teams of the person that require codes.
pub async fn required_of(db: &impl ConnectionTrait, user_id: &str) -> Result<Vec<String>> {
    let joined =
        members::Entity::find().filter(members::Column::UserId.eq(user_id)).all(db).await?;
    let mut ids: Vec<_> = joined.into_iter().map(|member| member.team_id).collect();
    ids.sort();
    ids.dedup();
    requiring(db, &ids).await
}

/// The people of the team who have no codes, by name.
pub async fn without_codes(db: &impl ConnectionTrait, team_id: &str) -> Result<Vec<users::Model>> {
    let mut people = people(db, members::Column::TeamId.eq(team_id)).await?;
    people.retain(|user| user.totp_sealed.is_none());
    people.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    Ok(people)
}

/// The people behind these members who can sign in.
async fn people(db: &impl ConnectionTrait, which: impl IntoCondition) -> Result<Vec<users::Model>> {
    let rows = members::Entity::find().filter(which).all(db).await?;
    let people = users::Entity::find()
        .filter(users::Column::Id.is_in(rows.into_iter().map(|row| row.user_id)))
        .filter(users::Column::DisabledAt.is_null());
    Ok(people.all(db).await?)
}

/// For a team that is deleted.
pub async fn forget(tx: &WriteTx, team_id: &str) -> Result<()> {
    let row = settings::Entity::delete_many().filter(settings::Column::Key.eq(key(team_id)));
    row.exec(&**tx).await?;
    Ok(())
}

/// Switches the rule of a team on or off.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequireTwoFactor {
    pub team_id: String,
    pub required: bool,
}

register_action!(RequireTwoFactor);

#[async_trait]
impl Action for RequireTwoFactor {
    const NAME: &'static str = "teams.require_two_factor";
    const PERMISSION: &'static str = "teams.update";
    // It is a protection, which an AI must not switch off by itself.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let team = teams::Entity::find_by_id(&self.team_id).one(&**tx).await?;
        let team = team.ok_or_else(|| Error::not_found("team"))?;
        Ok(Target {
            id: Some(team.id.clone()),
            team_id: team.id,
            project_id: None,
            environment_id: None,
            kind: "team",
        })
    }

    /// The same as for "company login only", which is the other rule about signing in.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        Ok(vec![("sso.update".to_owned(), self.target(tx).await?)])
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let mut warnings = Vec::new();
        if self.required {
            let owners = Condition::all()
                .add(members::Column::TeamId.eq(&*self.team_id))
                .add(members::Column::RoleId.eq(ROLE_OWNER))
                .add(members::Column::ProjectId.is_null())
                .add(members::Column::EnvironmentId.is_null());
            let owners = people(&**tx, owners).await?;
            if !owners.iter().any(|owner| owner.totp_sealed.is_some()) {
                let message = "First an Owner of the team has to switch on two-factor codes for \
                               their own account.";
                return Err(Error::conflict(message));
            }
            match without_codes(&**tx, &self.team_id).await?.len() {
                0 => {}
                1 => warnings.push(
                    "1 person has no two-factor codes. They and their API keys cannot reach the \
                     team until they set them up."
                        .to_owned(),
                ),
                many => warnings.push(format!(
                    "{many} people have no two-factor codes. They and their API keys cannot reach \
                     the team until they set them up."
                )),
            }
            if !self.company_accounts(tx).await?.is_empty() {
                let text = "People who use the company login have to sign in again, with a code.";
                warnings.push(text.to_owned());
            }
        }
        let before = !requiring(&**tx, std::slice::from_ref(&self.team_id)).await?.is_empty();
        Ok(Change {
            before: json!({ "require_two_factor": before }),
            after: json!({ "require_two_factor": self.required }),
            warnings,
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let before = !requiring(&**tx, std::slice::from_ref(&self.team_id)).await?.is_empty();
        forget(tx, &self.team_id).await?;
        if self.required {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key(&self.team_id)),
                value: Set(Some(Json(json!(true)))),
                value_sealed: Set(None),
            })
            .exec_without_returning(&**tx)
            .await?;
            if !before {
                sessions::Entity::delete_many()
                    .filter(sessions::Column::UserId.is_in(self.company_accounts(tx).await?))
                    .exec(&**tx)
                    .await?;
            }
        }
        let back = Self { team_id: self.team_id.clone(), required: before };
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!(back),
            expects: json!({ "require_two_factor": self.required }),
        };
        Ok((Ref { id: self.team_id.clone() }, undo))
    }
}

impl RequireTwoFactor {
    /// The people of the team with an account at a company login. Until now it asked for no code, so
    /// their sessions do not show that they have one.
    async fn company_accounts(&self, tx: &WriteTx) -> Result<Vec<String>> {
        let of_team = people(&**tx, members::Column::TeamId.eq(&*self.team_id)).await?;
        let accounts = linked_accounts::Entity::find()
            .filter(linked_accounts::Column::UserId.is_in(of_team.into_iter().map(|user| user.id)))
            .filter(linked_accounts::Column::Provider.starts_with("sso:"))
            .all(&**tx)
            .await?;
        Ok(accounts.into_iter().map(|account| account.user_id).collect())
    }
}
