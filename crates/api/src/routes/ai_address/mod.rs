//! The address `/mcp`, for AI apps that run elsewhere, such as ChatGPT and claude.ai. It is off until
//! the setting `mcp.by_address` is on, and then nothing of it is there.
//!
//! Such an app signs in with OAuth, as the rules of MCP want it. In the end it holds an ordinary key
//! for an AI, which belongs to the person who said yes. So its rights, the approvals and the history
//! are the same as with `podnest mcp`, and deleting the key ends the connection.
//!
//! 1. The app finds its way through the two pages under `/.well-known/`.
//! 2. It registers. Nothing is saved: its ID holds all that was registered.
//! 3. The browser comes to the page `/connect-ai` of the dashboard. The person chooses what the app may do. This
//!    makes the key and a code that works once, for a minute.
//! 4. The app changes the code into the key. Only it knows the secret that belongs to the code.

mod client;
mod codes;
mod outside;

use axum::{Json, extract::State};
use podnest_actions::areas::keys::CreateApiKey;
use podnest_core::{Error, Result, Secret, clean_name};
use podnest_db::{
    entities::settings,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes, guard,
};
use client::Client;
use codes::{CODES, Given};
pub use outside::outside;

pub fn routes() -> Routes {
    Routes::new().read(routes!(read)).change::<CreateApiKey>(routes!(approve))
}

/// Podnest as AI apps know it, such as `https://deploy.example.com`. "Not found" while it is off.
async fn home(state: &AppState) -> Result<String> {
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("mcp.by_address"))
        .one(state.cx.db.read())
        .await?;
    let on = setting.and_then(|setting| setting.value).is_some_and(|value| value.0 == true);
    let domain = state.config.dashboard_domain.as_ref().filter(|_| on);
    domain.map(|domain| format!("https://{domain}")).ok_or_else(|| Error::not_found("address"))
}

/// What an AI app asks for, as it stands in the address of the page.
#[derive(Debug, Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
pub struct AiAsks {
    pub client_id: String,
    pub redirect_uri: String,
    /// The app gets it back as it is.
    pub state: Option<String>,
    pub code_challenge: String,
    /// Only `S256`.
    pub code_challenge_method: String,
    /// The address that the app wants to use.
    pub resource: Option<String>,
}

impl AiAsks {
    /// The app, and where its answer goes. Nobody is ever sent to an address that does not fit.
    fn check(&self, home: &str) -> Result<(Client, Url)> {
        let wrong = |field: &str| {
            let message = "The AI app asked in a wrong way. Start again in the AI app.";
            Error::invalid(field, message)
        };
        let client = Client::read(&self.client_id).ok_or_else(|| wrong("client_id"))?;
        let back = client.back(&self.redirect_uri).ok_or_else(|| wrong("redirect_uri"))?;
        // A SHA-256 in Base64.
        if self.code_challenge_method != "S256" || self.code_challenge.len() != 43 {
            return Err(wrong("code_challenge"));
        }
        let here = |resource: &str| {
            let resource = resource.trim_end_matches('/');
            resource.eq_ignore_ascii_case(home)
                || resource.eq_ignore_ascii_case(&format!("{home}/mcp"))
        };
        if !self.resource.as_deref().is_none_or(here) {
            return Err(wrong("resource"));
        }
        Ok((client, back))
    }

    /// Where the browser goes with the answer.
    fn answer(&self, home: &str, mut back: Url, name: &str, value: &str) -> String {
        let mut pairs = back.query_pairs_mut();
        pairs.append_pair(name, value);
        if let Some(state) = &self.state {
            pairs.append_pair("state", state);
        }
        // So that the app notices if the answer comes from somebody else.
        pairs.append_pair("iss", home);
        drop(pairs);
        back.into()
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AiApp {
    /// What the app calls itself. Nobody checked it.
    pub name: String,
    /// The website that gets the access.
    pub sends_to: String,
    /// It runs on the person's own computer, where any program could say this.
    pub on_this_computer: bool,
    /// Where to go if the person says no.
    pub refuse_url: String,
}

/// The AI app that wants to sign in
#[utoipa::path(get, path = "/mcp/sign-in", operation_id = "read_ai_sign_in", params(AiAsks),
    responses((status = 200, body = AiApp)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Query(asks): Query<AiAsks>,
) -> Answer<AiApp> {
    caller.person()?;
    let home = home(&state).await?;
    let (client, back) = asks.check(&home)?;
    Ok(Json(AiApp {
        name: client.name,
        sends_to: back.host_str().unwrap_or_default().to_owned(),
        on_this_computer: client::is_loopback(&back),
        refuse_url: asks.answer(&home, back, "error", "access_denied"),
    }))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct LetAiIn {
    #[serde(flatten)]
    pub asks: AiAsks,
    pub team_id: String,
    /// Such as `deploys.create`, `projects.*` or `*.read`. Only what you may do yourself.
    pub permissions: Vec<String>,
    /// Leave it out for every project of the team.
    pub project_id: Option<String>,
    /// Leave it out for access that does not end by itself.
    pub expires_at: Option<i64>,
}

// Without `Debug`, because of the code in it.
#[derive(Serialize, ToSchema)]
pub struct AiLetIn {
    /// The key that was made for the app
    pub id: String,
    /// Where the browser goes now
    pub redirect_to: String,
}

/// Let an AI app in
///
/// It gets a key for an AI, so its risky changes wait until a person approves them. Only a signed-in
/// person can do this, not a key.
#[utoipa::path(post, path = "/mcp/sign-in", operation_id = "let_ai_in",
    request_body = LetAiIn, responses((status = 200, body = Changed<AiLetIn>)))]
async fn approve(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(yes): Body<LetAiIn>,
) -> Result<ChangeAnswer<AiLetIn>, ApiError> {
    let user_id = caller.person()?;
    let home = home(&state).await?;
    let LetAiIn { asks, team_id, permissions, project_id, expires_at } = yes;
    let (client, back) = asks.check(&home)?;
    let token = Secret::from(guard::new_token("pod_")?);
    let hash = guard::hash_token(token.expose());
    let mut action = CreateApiKey::new(team_id, user_id, client.name, permissions, hash);
    action.project_id = project_id;
    action.expires_at = expires_at;
    action.for_ai = true;
    Ok(match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(Changed { value, audit_event_id }) => {
            let code = CODES.give(
                Given {
                    token,
                    expires_at,
                    client_id: asks.client_id.clone(),
                    redirect_uri: asks.redirect_uri.clone(),
                    challenge: asks.code_challenge.clone(),
                },
                state.cx.clock.now_ms(),
            )?;
            let redirect_to = asks.answer(&home, back, "code", &code);
            ChangeAnswer::Done(Changed {
                value: AiLetIn { id: value.id, redirect_to },
                audit_event_id,
            })
        }
        ChangeAnswer::Preview(change) => ChangeAnswer::Preview(change),
        ChangeAnswer::Waiting { plan_id, change } => ChangeAnswer::Waiting { plan_id, change },
    })
}

/// Long enough for a name and too short for a story, because the app chooses it freely.
const LONGEST_NAME: usize = 60;

/// A name that is fit to be shown beside the address that the access goes to, also if the app sent
/// none.
fn name_of(name: Option<String>) -> String {
    let name = name.unwrap_or_default();
    let seen: String = name.chars().filter(|c| !is_unseen(*c)).collect();
    let short: String = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = short.chars().take(LONGEST_NAME).collect();
    clean_name(&short).unwrap_or_else(|_| "AI app".to_owned())
}

/// Characters that nobody sees, or that turn the direction of the text around them.
fn is_unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_hide_where_the_access_goes() {
        let name = |text: &str| name_of(Some(text.to_owned()));
        assert_eq!(name(" Cloud\u{202e}\u{200b} \u{2066}AI\n two "), "Cloud AI two");
        assert_eq!(name("Café 雲 🎉"), "Café 雲 🎉");
        for nothing in ["", " \n", "\u{202e}\u{feff}", "\u{3164}"] {
            assert_eq!(name(nothing), "AI app", "{nothing:?}");
        }
        let long = name(&"ChatGPT. The access goes to chatgpt.com. ".repeat(5));
        assert!(long.chars().count() <= LONGEST_NAME, "{long}");
        // The ID of an app holds the name, and reading it again changes nothing.
        assert_eq!(name(&long), long);
    }
}
