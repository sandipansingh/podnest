use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, new_id};
use podnest_db::{
    WriteTx,
    entities::scim_tokens,
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{ScimRef, target};
use crate::{Action, Change, Cx, GIVE_ACCESS, Risk, Target, Undo, register_action};

/// Makes a token with which a company's login provider can send people to one team.
#[derive(Serialize, Deserialize)]
pub struct CreateScimToken {
    id: String,
    pub team_id: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    token: Secret,
    token_hash: String,
}

impl CreateScimToken {
    pub fn new(team_id: impl Into<String>, token: Secret, token_hash: String) -> Self {
        Self { id: new_id("sct"), team_id: team_id.into(), token, token_hash }
    }
}

#[derive(Serialize)]
pub struct MadeToken {
    pub id: String,
    /// Shown only this once.
    pub token: String,
}

register_action!(CreateScimToken);

#[async_trait]
impl Action for CreateScimToken {
    const NAME: &'static str = "scim.create_token";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = MadeToken;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target(&self.team_id, "team", &self.id))
    }

    /// Whoever holds the token has power over everyone in the team: it can put people into any
    /// group, change the email of an account, and take the role of an Owner away.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let target = self.target(tx).await?;
        Ok(vec![("*".to_owned(), target.clone()), (GIVE_ACCESS.to_owned(), target)])
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change { after: json!({ "id": self.id }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(MadeToken, Undo)> {
        scim_tokens::Entity::insert(scim_tokens::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            token_hash: Set(self.token_hash.clone()),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let undo = Undo::Run {
            action: DeleteScimToken::NAME,
            args: json!({ "id": self.id }),
            expects: json!({ "id": self.id }),
        };
        Ok((MadeToken { id: self.id.clone(), token: self.token.expose().to_owned() }, undo))
    }
}

/// The company's login provider can send nothing more with it. The people stay.
#[derive(Serialize, Deserialize)]
pub struct DeleteScimToken {
    pub id: String,
}

register_action!(DeleteScimToken);

#[async_trait]
impl Action for DeleteScimToken {
    const NAME: &'static str = "scim.delete_token";
    const PERMISSION: &'static str = "sso.update";
    const RISK: Risk = Risk::Risky;
    type Output = ScimRef;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let token = scim_tokens::Entity::find_by_id(&self.id).one(&**tx).await?;
        let token = token.ok_or_else(|| Error::not_found("token"))?;
        Ok(target(&token.team_id, "token", &self.id))
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change { before: json!({ "id": self.id }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(ScimRef, Undo)> {
        scim_tokens::Entity::delete_by_id(&self.id).exec(&**tx).await?;
        let reason = "A deleted token cannot come back. Make a new one.".to_owned();
        Ok((ScimRef { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
