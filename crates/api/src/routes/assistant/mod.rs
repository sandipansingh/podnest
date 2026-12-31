//! The AI assistant in the dashboard. It is off until an Owner fills in a provider's address, a
//! model and a key.
//!
//! For each question, `web` passes messages between the provider and the same tools that an AI app
//! gets from `podnest mcp`. Those call this API with a key that is marked as an AI's, so everything
//! that holds for an AI from outside holds here too, and there are no rules of its own to forget.
//! Nothing of a conversation is saved. The browser sends it along with the next question.

mod provider;

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr},
    sync::{LazyLock, Mutex},
};

use axum::{Json, extract::State};
use podnest_actions::{
    areas::assistant::{self, Account, AskAssistant, ChangeAssistant, target_of},
    instance_team,
};
use podnest_core::{Error, Result, Secret};
use podnest_integrations::network::Reach;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::routes;

use crate::{
    Answer, ApiError, AppState, Body, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes, guard,
};
use provider::Provider;

/// How often the model may answer for one question. Each time costs money.
const MOST_ROUNDS: usize = 16;
/// Tools that one answer may use.
const MOST_AT_ONCE: usize = 10;
const MOST_MESSAGES: usize = 50;
const MOST_LETTERS: usize = 100_000;

pub fn routes() -> Routes {
    Routes::new()
        .read(routes!(read))
        .change::<ChangeAssistant>(routes!(switch_on))
        .change::<ChangeAssistant>(routes!(switch_off))
        .change::<AskAssistant>(routes!(ask))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct OfTeam {
    team_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Assistant {
    pub on: bool,
    /// The address of the AI provider.
    pub url: Option<String>,
    pub model: Option<String>,
}

/// Whether a team's AI assistant is on
#[utoipa::path(get, path = "/assistant", operation_id = "read_assistant", params(OfTeam),
    responses((status = 200, body = Assistant)))]
async fn read(
    State(state): State<AppState>,
    caller: Caller,
    Query(OfTeam { team_id }): Query<OfTeam>,
) -> Answer<Assistant> {
    caller.require("assistant.read", &target_of(&team_id))?;
    let account = assistant::read(state.cx.db.read(), &state.cx.secrets, &team_id).await?;
    let on = account.is_some();
    let (url, model) = account.map(|account| (account.url, account.model)).unzip();
    Ok(Json(Assistant { on, url, model }))
}

// Without `Debug`, because of the key.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewAssistant {
    pub team_id: String,
    /// Where the provider takes "chat completions" as OpenAI does, such as
    /// `https://api.example.com/v1`.
    pub url: String,
    /// As the provider writes it.
    pub model: String,
    #[schema(value_type = String)]
    pub key: Secret,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AssistantChanged {
    pub audit_event_id: String,
}

/// Switch the AI assistant on
///
/// Everything it reads for its answers goes to this provider. The provider may ask for money.
#[utoipa::path(put, path = "/assistant", operation_id = "switch_assistant_on",
    request_body = NewAssistant, responses((status = 200, body = AssistantChanged)))]
async fn switch_on(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(new): Body<NewAssistant>,
) -> Result<ChangeAnswer<()>, ApiError> {
    let account = Some(Account { url: new.url, model: new.model, key: new.key });
    caller.change(&state, plan, ChangeAssistant { team_id: new.team_id, account }).await
}

/// Switch the AI assistant off, and forget its key
#[utoipa::path(delete, path = "/assistant", operation_id = "switch_assistant_off", params(OfTeam),
    responses((status = 200, body = AssistantChanged)))]
async fn switch_off(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Query(OfTeam { team_id }): Query<OfTeam>,
) -> Result<ChangeAnswer<()>, ApiError> {
    caller.change(&state, plan, ChangeAssistant { team_id, account: None }).await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub team_id: String,
    /// The conversation so far. The last one is the new question.
    pub messages: Vec<Said>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Said {
    pub by: Speaker,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    Person,
    Assistant,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Answered {
    pub text: String,
    /// What it did for this, in order.
    pub steps: Vec<Step>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Step {
    /// Such as `GET /projects`.
    pub operation: String,
    /// Whether it was a change, and not only a look.
    pub changes: bool,
    pub failed: bool,
    /// The plan that waits until a person approves it.
    pub plan_id: Option<String>,
}

/// Ask the AI assistant
///
/// Only a signed-in person can do this. The assistant can do what this person can, and its risky
/// changes wait for approval.
#[utoipa::path(post, path = "/assistant/ask", operation_id = "ask_assistant",
    request_body = Question, responses((status = 200, body = Changed<Answered>)))]
async fn ask(
    State(state): State<AppState>,
    caller: Caller,
    Query(plan): Query<PlanOnly>,
    Body(question): Body<Question>,
) -> Result<ChangeAnswer<Answered>, ApiError> {
    let user_id = caller.person()?.to_owned();
    check(&question.messages)?;
    let Question { team_id, messages } = question;
    let token = token_of(&team_id, &user_id)?;
    let action = AskAssistant {
        team_id: team_id.clone(),
        user_id,
        token_hash: guard::hash_token(token.expose()),
    };
    let audit_event_id = match caller.change(&state, plan, action).await? {
        ChangeAnswer::Done(done) => done.audit_event_id,
        ChangeAnswer::Preview(change) => return Ok(ChangeAnswer::Preview(change)),
        ChangeAnswer::Waiting { plan_id, change } => {
            return Ok(ChangeAnswer::Waiting { plan_id, change });
        }
    };
    let db = state.cx.db.read();
    let account = assistant::read(db, &state.cx.secrets, &team_id).await?;
    let account = account.ok_or_else(|| Error::conflict("The assistant is off."))?;
    let provider = Provider::new(account, Reach::new(instance_team(db).await? == team_id))?;
    let tools = podnest_mcp::Server::connect(&own_address(&state), token).await?;
    let value = converse(&provider, &tools, messages).await?;
    Ok(ChangeAnswer::Done(Changed { value, audit_event_id }))
}

fn check(messages: &[Said]) -> Result<()> {
    if messages.last().is_none_or(|last| last.by != Speaker::Person || last.text.trim().is_empty())
    {
        return Err(Error::invalid("messages", "Write a question."));
    }
    let letters: usize = messages.iter().map(|said| said.text.len()).sum();
    if messages.len() > MOST_MESSAGES || letters > MOST_LETTERS {
        let message = "This conversation is too long. Start a new one.";
        return Err(Error::invalid("messages", message));
    }
    Ok(())
}

/// The token of the key with which the assistant works for this person. Only `web` ever has it, and
/// two questions at once share it.
fn token_of(team_id: &str, user_id: &str) -> Result<Secret> {
    static TOKENS: LazyLock<Mutex<HashMap<String, Secret>>> = LazyLock::new(Mutex::default);
    let mut tokens = TOKENS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let name = format!("{team_id} {user_id}");
    if let Some(token) = tokens.get(&name) {
        return Ok(token.clone());
    }
    let token = Secret::from(guard::new_token("pod_")?);
    tokens.insert(name, token.clone());
    Ok(token)
}

/// Where `web` reaches itself.
fn own_address(state: &AppState) -> String {
    let mut address = state.config.web_addr;
    if address.ip().is_unspecified() {
        address.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    format!("http://{address}")
}

/// Lets the model use the tools until it has an answer.
async fn converse(
    provider: &Provider,
    server: &podnest_mcp::Server,
    said: Vec<Said>,
) -> Result<Answered> {
    let rules = format!(
        "You are the assistant in the dashboard of Podnest. Answer the person in their language, \
         in short and plain words, and only as text without formatting. Say what you did, and what \
         waits for them. Never ask for a password or a key.\n\n{}",
        server.instructions()
    );
    let mut messages = vec![json!({ "role": "system", "content": rules })];
    messages.extend(said.into_iter().map(|said| {
        let role = if said.by == Speaker::Person { "user" } else { "assistant" };
        json!({ "role": role, "content": said.text })
    }));
    let tools: Vec<_> = podnest_mcp::tools().iter().map(as_function).collect();
    let mut steps = Vec::new();
    for _ in 0..MOST_ROUNDS {
        let message = match provider.next(&messages, &tools).await {
            Ok(message) => message,
            // The person must still learn what was already done.
            Err(error) if !steps.is_empty() => {
                return Ok(Answered { text: error.public_message(), steps });
            }
            Err(error) => return Err(error),
        };
        let calls = message["tool_calls"].as_array().cloned().unwrap_or_default();
        if calls.is_empty() {
            let text = message["content"].as_str().unwrap_or_default().trim();
            let text = if text.is_empty() { "The AI gave no answer." } else { text };
            return Ok(Answered { text: text.to_owned(), steps });
        }
        messages.push(message);
        for (number, call) in calls.iter().enumerate() {
            let text = if number < MOST_AT_ONCE {
                use_tool(server, &call["function"], &mut steps).await
            } else {
                "Not done. Use fewer tools at once.".to_owned()
            };
            messages.push(json!({ "role": "tool", "tool_call_id": call["id"], "content": text }));
        }
    }
    let text = "I stopped here, because this took too many steps. Ask for a smaller part of it.";
    Ok(Answered { text: text.to_owned(), steps })
}

async fn use_tool(server: &podnest_mcp::Server, call: &Value, steps: &mut Vec<Step>) -> String {
    let name = call["name"].as_str().unwrap_or_default();
    // The arguments are JSON inside a text. Some send nothing if there are none.
    let arguments = match call["arguments"].as_str().map(str::trim) {
        None | Some("") => json!({}),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(arguments) => arguments,
            Err(_) => return "The arguments are not valid JSON.".to_owned(),
        },
    };
    let operation = arguments["operation"].as_str().unwrap_or_default().to_owned();
    let Some(used) = server.use_tool(name, arguments).await else {
        return "There is no such tool.".to_owned();
    };
    // Looking up what is possible is of no interest to the person.
    if matches!(name, "read" | "make_change") {
        let changes = name == "make_change";
        steps.push(Step { operation, changes, failed: used.failed, plan_id: used.plan_id });
    }
    used.text
}

/// A tool in the form that providers want.
fn as_function(tool: &podnest_mcp::Tool) -> Value {
    json!({ "type": "function", "function": {
        "name": tool.name,
        "description": tool.description,
        "parameters": tool.input_schema,
    } })
}
