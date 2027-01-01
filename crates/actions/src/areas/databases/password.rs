use podnest_core::SecretBox;
use sha2::{Digest, Sha256};
use url::Url;

use super::*;
use crate::mark;

const LEAST: usize = 8;
const MOST: usize = 128;

/// 192 random bits, in characters that need no quoting anywhere.
pub fn random() -> Result<Secret> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).internal()?;
    Ok(Secret::from(bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
}

pub fn check(password: &Secret) -> Result<()> {
    let password = password.expose();
    let length = password.chars().count();
    if (LEAST..=MOST).contains(&length) && !password.chars().any(char::is_control) {
        return Ok(());
    }
    let message = "Use 8 to 128 characters, without line breaks.";
    Err(Error::invalid("password", message))
}

/// Every way in which the passwords of a database can stand in its log: as they are, in SQL, as their
/// hash, and as the token that some kinds make from it.
pub fn in_logs(
    secrets: &SecretBox,
    service: &services::Model,
    database: &databases::Model,
) -> Result<Vec<Secret>> {
    let engine = input::engine(&database.engine)?;
    let place = password_place(&database.id);
    let mut all = Vec::new();
    for sealed in [&database.password_sealed, &database.next_password_sealed].into_iter().flatten()
    {
        let password = String::from_utf8(secrets.open(sealed.as_str(), &place)?).internal()?;
        let escaped = password.replace('\\', r"\\").replace('\'', r"\'");
        let hash = Sha256::digest(&password);
        all.extend([
            Secret::from(password.replace('\'', "''")),
            Secret::from(escaped),
            Secret::from(hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>()),
        ]);
        let password = Secret::from(password);
        if !shows_password(&*engine) {
            let url = engine.url(&spec(service, database, "", password.clone(), None)?);
            let url = Url::parse(url.expose()).internal()?;
            all.extend(url.query_pairs().map(|(_, token)| Secret::from(token.into_owned())));
        }
        all.push(password);
    }
    Ok(all)
}

/// Gives a database a new password. Until `engine` has changed it, the old one works.
#[derive(Serialize, Deserialize)]
pub struct SetPassword {
    id: String,
    #[serde(with = "podnest_core::secret::for_sealing")]
    password: Secret,
}

impl SetPassword {
    /// The password this gives, for showing a random one once.
    pub fn password(&self) -> &Secret {
        &self.password
    }

    /// Makes a random one if none is given.
    pub fn new(id: impl Into<String>, password: Option<Secret>) -> Result<Self> {
        let password = password.map_or_else(random, Ok)?;
        Ok(Self { id: id.into(), password })
    }
}

register_action!(SetPassword);

/// The one it has, or will have soon.
pub(super) fn newest(database: &databases::Model) -> Result<&podnest_db::values::Sealed> {
    let newest = database.next_password_sealed.as_ref().or(database.password_sealed.as_ref());
    newest.ok_or_else(|| Error::conflict("This database has no password."))
}

#[async_trait]
impl Action for SetPassword {
    const NAME: &'static str = "databases.set_password";
    const PERMISSION: &'static str = "databases.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find_active(&**tx, &self.id).await?;
        folder::must_be_a_server(&found.database, "given a password")?;
        check(&self.password)?;
        let mut warnings =
            vec!["The database restarts. Apps need the new password to connect again.".to_owned()];
        let start = "These are connected, and get it with their next deploy or restart:";
        warnings.extend(apps::warning(tx, &self.id, start).await?);
        Ok(Change {
            before: json!({ "password": mark(newest(&found.database)?) }),
            after: json!({ "password": "a new one" }),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let Found { service, database, .. } = find_active(&**tx, &self.id).await?;
        let place = password_place(&database.id);
        let old = cx.secrets.open(newest(&database)?.as_str(), &place)?;
        let sealed = cx.secrets.seal(self.password.expose().as_bytes(), &place)?.into();
        let undo = Undo::Run {
            action: Self::NAME,
            // These are sealed before they are saved.
            args: json!({ "id": self.id, "password": String::from_utf8(old).internal()? }),
            expects: json!({ "password": mark(&sealed) }),
        };
        let mut row = database.into_active_model();
        row.next_password_sealed = Set(Some(sealed));
        row.update(&**tx).await?;
        apply_later(cx, tx, &service).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}
