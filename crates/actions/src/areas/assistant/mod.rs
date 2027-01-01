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
use podnest_integrations::{ai::AiProvider, open_with};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::{
    Action, Change, Cx, Risk, Target, Undo,
    areas::connections::{self as team_connections, UNCHECKED, find_in_team, read_settings},
    instance_team, mark, register_action,
};

const PROVIDER: &str = "assistant";
/// A plan waits for a day, and can only be approved while the key that asked for it is valid.
const KEY_LASTS_MS: i64 = 2 * 24 * 60 * 60 * 1000;

/// The account that a team's assistant uses. It is saved like the settings of any connection, so all
/// its fields are texts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// Without `/chat/completions`.
    pub url: String,
    pub model: String,
    /// Empty while saved, if the key is in a connection. Also if the provider needs none.
    #[serde(with = "podnest_core::secret::for_sealing")]
    pub key: Secret,
    /// The team's connection with the key. The address stays the one that was approved here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    /// More headers of that connection, each a name and a value. They are never saved here.
    #[serde(skip)]
    pub headers: Vec<(String, Secret)>,
}

/// The team's assistant with its key, if it is on.
///
/// It is off while its connection is gone, or leads to an address that nobody approved for it.
pub async fn read(
    db: &impl ConnectionTrait,
    secrets: &SecretBox,
    team_id: &str,
) -> Result<Option<Account>> {
    let Some(saved) = saved(db, secrets, team_id).await? else { return Ok(None) };
    let Some(id) = &saved.connection_id else { return Ok(Some(saved)) };
    match through(db, secrets, team_id, id, &saved.model).await {
        Ok(account) => Ok(Some(account).filter(|account| account.url == saved.url)),
        Err(error @ Error::Internal(_)) => Err(error),
        Err(_) => Ok(None),
    }
}

/// An account with the address and the key of one of the team's connections.
pub async fn through(
    db: &impl ConnectionTrait,
    secrets: &SecretBox,
    team_id: &str,
    connection_id: &str,
    model: &str,
) -> Result<Account> {
    let row = ai_connection(db, team_id, connection_id).await?;
    let first_team = instance_team(db).await? == team_id;
    let settings = read_settings(secrets, &row)?;
    let chat = open_with::<dyn AiProvider>(&row.provider, settings, first_team)?.chat();
    let account = Account {
        url: chat.url.into(),
        model: model.to_owned(),
        key: chat.key.unwrap_or_else(|| Secret::from("")),
        connection_id: Some(row.id),
        headers: chat.headers,
    };
    account.checked(first_team)
}

/// Not the row of an assistant itself.
async fn ai_connection(
    db: &impl ConnectionTrait,
    team_id: &str,
    id: &str,
) -> Result<connections::Model> {
    let row = find_in_team(db, team_id, id).await?;
    if row.kind != ConnectionKind::Ai || row.provider == PROVIDER {
        return Err(Error::invalid("connection_id", "This connection is not to an AI provider."));
    }
    Ok(row)
}

/// As it was saved, without the key if that is in a connection.
pub async fn saved(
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

    /// Its key costs the team money.
    async fn needs(&self, _tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let connection = self.account.as_ref().and_then(|account| account.connection_id.as_ref());
        let need = |id: &String| {
            ("connections.read".to_owned(), team_connections::target_of(&self.team_id, id))
        };
        Ok(connection.map(need).into_iter().collect())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let mut warnings = Vec::new();
        let after = match self.checked(tx).await? {
            Some(Account { url, model, connection_id, .. }) => {
                let key = match connection_id {
                    Some(id) => {
                        let row = ai_connection(&**tx, &self.team_id, &id).await?;
                        format!("the one of the connection {}", row.name)
                    }
                    None => "a new one".to_owned(),
                };
                warnings.push(format!(
                    "Everything the assistant reads goes to {url}, such as names, settings and \
                     logs. So does the key."
                ));
                if url.starts_with("http:") {
                    warnings.push("It goes there without encryption.".to_owned());
                }
                json!({ "url": url, "model": model, "key": key })
            }
            None => shown(None),
        };
        let before = shown(find(&**tx, &self.team_id).await?.as_ref());
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let before = saved(&**tx, &cx.secrets, &self.team_id).await?;
        if let Some(row) = find(&**tx, &self.team_id).await? {
            row.delete(&**tx).await?;
        }
        let mut row = None;
        if let Some(account) = &self.checked(tx).await? {
            if let Some(id) = &account.connection_id {
                let now = through(&**tx, &cx.secrets, &self.team_id, id, &account.model).await?;
                if now.url != account.url {
                    return Err(Error::conflict(
                        "This connection has another address by now. Choose it again.",
                    ));
                }
            }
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
        let mut account = account.checked(first_team)?;
        if account.connection_id.is_some() {
            account.key = Secret::from("");
        }
        Ok(Some(account))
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
        if (key.is_empty() && self.connection_id.is_none())
            || !key.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(Error::invalid("key", "Enter the key from the provider."));
        }
        let url = url.as_str().trim_end_matches('/').to_owned();
        if url.len() > 500 {
            return wrong("This address is too long.");
        }
        let connection_id = self.connection_id.clone();
        let headers = self.headers.clone();
        Ok(Self { url, model: model.to_owned(), key: key.into(), connection_id, headers })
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
            user_id: Set(Some(self.user_id.clone())),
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
