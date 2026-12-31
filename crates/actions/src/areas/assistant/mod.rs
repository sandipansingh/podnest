//! The AI assistant in the dashboard, which works with a team's own account at an AI provider.
//!
//! It is off until an Owner fills in an address, a model and a key. It works like an AI from
//! outside: with a key that is marked as an AI's and belongs to the person who asks. So it never has
//! more rights than that person, and its risky changes wait for approval.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, Secret, SecretBox, new_id};
use podnest_db::{
    WriteTx,
    entities::{api_keys, connections},
    kinds::ConnectionKind,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, ModelTrait,
        QueryFilter, sea_query::OnConflict,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::{
    Action, Change, Cx, Risk, Target, Undo, areas::connections::UNCHECKED, instance_team, mark,
    register_action,
};

const PROVIDER: &str = "assistant";
/// A plan waits for a day, and can only be approved while the key that asked for it is valid.
const KEY_LASTS_MS: i64 = 2 * 24 * 60 * 60 * 1000;

/// The account that a team's assistant uses.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Without `/chat/completions`.
    pub url: String,
    pub model: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub key: Secret,
}

/// The team's assistant, if it is on.
pub async fn read(
    db: &impl ConnectionTrait,
    secrets: &SecretBox,
    team_id: &str,
) -> Result<Option<Account>> {
    let row = find(db, team_id).await?;
    row.map(|row| {
        let plain = secrets.open(row.settings_sealed.as_str(), &place(&row.id))?;
        serde_json::from_slice(&plain).internal()
    })
    .transpose()
}

async fn find(db: &impl ConnectionTrait, team_id: &str) -> Result<Option<connections::Model>> {
    let row = connections::Entity::find()
        .filter(connections::Column::TeamId.eq(team_id))
        .filter(connections::Column::Kind.eq(ConnectionKind::Ai))
        .filter(connections::Column::Provider.eq(PROVIDER));
    Ok(row.one(db).await?)
}

fn place(id: &str) -> String {
    format!("connections:{id}")
}

pub fn target_of(team_id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "assistant",
        id: None,
    }
}

/// Switches the assistant on with an account, or off. Undo keeps the account before, sealed.
#[derive(Serialize, Deserialize)]
pub struct ChangeAssistant {
    pub team_id: String,
    pub account: Option<Account>,
}

register_action!(ChangeAssistant);

#[async_trait]
impl Action for ChangeAssistant {
    const NAME: &'static str = "assistant.change";
    const PERMISSION: &'static str = "assistant.update";
    /// What the assistant reads goes to this address.
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target_of(&self.team_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let mut warnings = Vec::new();
        let after = match self.checked(tx).await? {
            Some(Account { url, model, .. }) => {
                warnings.push(format!(
                    "Everything the assistant reads goes to {url}, such as names, settings and \
                     logs. So does the key."
                ));
                if url.starts_with("http:") {
                    warnings.push("It goes there without encryption.".to_owned());
                }
                json!({ "url": url, "model": model, "key": "a new one" })
            }
            None => shown(None),
        };
        let before = shown(find(&**tx, &self.team_id).await?.as_ref());
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let before = read(&**tx, &cx.secrets, &self.team_id).await?;
        if let Some(row) = find(&**tx, &self.team_id).await? {
            row.delete(&**tx).await?;
        }
        let mut row = None;
        if let Some(account) = &self.checked(tx).await? {
            let id = new_id("con");
            let sealed = cx.secrets.seal(&serde_json::to_vec(account).internal()?, &place(&id))?;
            let new = connections::ActiveModel {
                id: Set(id),
                team_id: Set(self.team_id.clone()),
                kind: Set(ConnectionKind::Ai),
                provider: Set(PROVIDER.to_owned()),
                name: Set(name_of(account)),
                settings_sealed: Set(sealed.into()),
                status: Set(UNCHECKED.to_owned()),
            };
            row = Some(new.insert(&**tx).await?);
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: serde_json::to_value(Self { team_id: self.team_id.clone(), account: before })
                .internal()?,
            expects: shown(row.as_ref()),
        };
        Ok(((), undo))
    }
}

/// With a mark of the key, so that undo refuses when there is another one since.
fn shown(row: Option<&connections::Model>) -> Value {
    let (url, model) = row.and_then(|row| row.name.split_once(BETWEEN)).unzip();
    json!({ "url": url, "model": model, "key": row.map(|row| mark(&row.settings_sealed)) })
}

/// An address has no spaces, so the first one of these always ends it, whatever the model's name.
const BETWEEN: &str = " with ";

/// What people see in the list of connections. A preview cannot open the settings, so it reads the
/// address and the model from here.
fn name_of(account: &Account) -> String {
    format!("{}{BETWEEN}{}", account.url, account.model)
}

impl ChangeAssistant {
    async fn checked(&self, tx: &WriteTx) -> Result<Option<Account>> {
        let Some(account) = &self.account else { return Ok(None) };
        let first_team = instance_team(&**tx).await? == self.team_id;
        account.checked(first_team).map(Some)
    }
}

impl Account {
    fn checked(&self, first_team: bool) -> Result<Self> {
        let wrong = |message: &str| Err(Error::invalid("url", message));
        // People copy the whole address from an example.
        let text = self.url.trim().trim_end_matches('/');
        let text = text.strip_suffix("/chat/completions").unwrap_or(text);
        let Ok(url) = Url::parse(text) else {
            return wrong("Enter an address, such as https://api.example.com/v1.");
        };
        if !url.username().is_empty() || url.password().is_some() {
            return wrong("Put the key into its own field, not into the address.");
        }
        if url.query().is_some() || url.fragment().is_some() || url.host_str().is_none() {
            return wrong("The address must end with a path, such as /v1.");
        }
        match url.scheme() {
            "https" => {}
            // A model in the owner's own network often has no certificate.
            "http" if first_team => {}
            _ => {
                return wrong(
                    "The address must start with https://, or others could read the key on the way.",
                );
            }
        }
        let model = self.model.trim();
        // Other letters could look like something else to the person who approves it.
        let plain = |byte: u8| byte.is_ascii_graphic() || byte == b' ';
        if model.is_empty() || model.len() > 200 || !model.bytes().all(plain) {
            return Err(Error::invalid(
                "model",
                "Enter the model's name, as the provider writes it.",
            ));
        }
        let key = self.key.expose().trim();
        if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Error::invalid("key", "Enter the key from the provider."));
        }
        let url = url.as_str().trim_end_matches('/').to_owned();
        if url.len() > 500 {
            return wrong("This address is too long.");
        }
        Ok(Self { url, model: model.to_owned(), key: key.into() })
    }
}

/// Lets the assistant work for a person for one question. It gets a key that is marked as an AI's.
#[derive(Serialize, Deserialize)]
pub struct AskAssistant {
    pub team_id: String,
    pub user_id: String,
    /// Of the key's token, which only the caller knows.
    pub token_hash: String,
}

register_action!(AskAssistant);

#[async_trait]
impl Action for AskAssistant {
    const NAME: &'static str = "assistant.ask";
    /// It costs the team money, so only an Owner has it until a role gives it.
    const PERMISSION: &'static str = "assistant.use";
    const RISK: Risk = Risk::Risky;
    type Output = ();

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(target_of(&self.team_id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if find(&**tx, &self.team_id).await?.is_none() {
            return Err(Error::conflict("The assistant is off."));
        }
        Ok(Change::default())
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        // One key for each person and team. A plan names the key that asked for it, so it stays.
        api_keys::Entity::insert(api_keys::ActiveModel {
            id: Set(format!("key_assistant_{}_{}", self.team_id, self.user_id)),
            team_id: Set(self.team_id.clone()),
            user_id: Set(self.user_id.clone()),
            name: Set("Assistant".to_owned()),
            token_hash: Set(self.token_hash.clone()),
            // Never more than the person may do, see `Access`.
            permissions: Set(Json(json!(["*"]))),
            expires_at: Set(Some(cx.clock.now_ms() + KEY_LASTS_MS)),
            for_ai: Set(true),
            ..Default::default()
        })
        .on_conflict(
            OnConflict::column(api_keys::Column::Id)
                // Not its permissions: the person may have narrowed them.
                .update_columns([api_keys::Column::TokenHash, api_keys::Column::ExpiresAt])
                .to_owned(),
        )
        .exec_without_returning(&**tx)
        .await?;
        let reason = "A question cannot be taken back. What the assistant changed can.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}
