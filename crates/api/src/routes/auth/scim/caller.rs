//! Who sends people: a token of one team.

use axum::{
    extract::FromRequestParts,
    http::{StatusCode, header, request::Parts},
    response::Response,
};
use podnest_actions::{Action, Actor, ActorKind};
use podnest_core::Error;
use podnest_db::{
    entities::scim_tokens,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
};
use serde_json::json;

use super::answer::{ScimError, scim_json};
use crate::{AppState, PlanOnly, guard};

/// Writing down each use would be one more write for every request.
const NOTE_USE_EVERY_MS: i64 = 5 * 60 * 1000;

pub struct ScimCaller {
    /// The only team that this token can touch.
    pub team_id: String,
    actor: Actor,
}

impl FromRequestParts<AppState> for ScimCaller {
    type Rejection = ScimError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ScimError> {
        let header = parts.headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        let token = header
            .and_then(|value| value.split_once(' '))
            .filter(|(kind, _)| kind.eq_ignore_ascii_case("bearer"))
            .ok_or(Error::SignedOut)?
            .1;
        let row = scim_tokens::Entity::find()
            .filter(scim_tokens::Column::TokenHash.eq(guard::hash_token(token.trim())))
            .one(state.cx.db.read())
            .await?
            .ok_or(Error::SignedOut)?;

        let now = state.cx.clock.now_ms();
        if row.last_used_at.is_none_or(|at| at + NOTE_USE_EVERY_MS <= now) {
            let tx = state.cx.db.begin_write().await?;
            scim_tokens::Entity::update_many()
                .col_expr(scim_tokens::Column::LastUsedAt, Expr::value(now))
                .filter(scim_tokens::Column::Id.eq(row.id.as_str()))
                .exec(&*tx)
                .await?;
            tx.commit().await?;
        }
        let ip = Some(guard::address(parts)).filter(|ip| !ip.is_unspecified());
        // The company's provider is no person here. The audit log names the token.
        let actor = Actor { kind: ActorKind::System, id: format!("scim:{}", row.id), ip };
        Ok(Self { team_id: row.team_id, actor })
    }
}

impl ScimCaller {
    /// Makes a change. If it returns an answer, send that one, because nothing was done:
    /// `?plan=true` only shows the change.
    ///
    /// Providers send everything again and again. What changes nothing is not written down.
    pub async fn change<A: Action + Clone>(
        &self,
        state: &AppState,
        plan: PlanOnly,
        action: A,
    ) -> Result<Option<Response>, ScimError> {
        let change = podnest_actions::preview(&state.cx, &self.actor, action.clone()).await?;
        if plan.plan {
            let body = json!({ "plan_id": null, "change": change });
            return Ok(Some(scim_json(StatusCode::OK, &body)));
        }
        if change.before != change.after {
            podnest_actions::run(&state.cx, &self.actor, action).await?;
            state.engine.wake();
        }
        Ok(None)
    }
}
