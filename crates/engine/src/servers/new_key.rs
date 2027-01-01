//! Puts another key of Podnest on a server. The old one goes only after the new one has signed in,
//! so Podnest never locks itself out.

use std::time::Duration;

use anyhow::Context;
use podnest_actions::{
    Actor,
    areas::servers::{Credentials, KeyStep, SaveKeyStep},
    run,
};
use podnest_core::{Error, Result};
use podnest_db::entities::servers;

use super::{
    Servers,
    link::{Link, Login, quote},
    login,
};

const SCRIPT: &str = include_str!("new_key.sh");
const LIMIT: Duration = Duration::from_secs(30);

impl Servers {
    /// Does what is left of a change of the key. Nothing, for most servers.
    pub(super) async fn change_key(&self, row: servers::Model) -> Result<servers::Model> {
        let credentials = Credentials::open(&self.cx.secrets, &row)?;
        if credentials.next.is_none() && credentials.retired.is_empty() {
            return Ok(row);
        }
        let before = login(&row, &credentials)?.context("a server with a known key")?;
        let old = credentials.public_key;
        if let Some(next) = credentials.next {
            let login = Login { private_key: next.private_key, ..before.clone() };
            self.try_key(&row.id, &before, &old, login, &next.public_key).await?;
        }
        let row = self.row(&row.id).await?;
        let credentials = Credentials::open(&self.cx.secrets, &row)?;
        let link = Link::new(login(&row, &credentials)?.context("a server with a known key")?)?;
        for key in &credentials.retired {
            // If the connection breaks, the next check does it again.
            let removed = change(&link, "remove", key, "").await?;
            self.save_step(&row.id, KeyStep::Removed, key).await?;
            let by_hand = |why: &str| {
                Error::conflict(format!(
                    "Podnest uses the new key now, but the old one {why}. Take it off {} yourself: \
                     {key}",
                    link.login().host
                ))
            };
            removed.map_err(|why| by_hand(&format!("could not be removed ({why})")))?;
            // Only this time its private half is still known.
            if *key == old && Link::new(before.clone())?.signs_in().await? {
                return Err(by_hand("still opens the server from another place"));
            }
        }
        Ok(row)
    }

    async fn try_key(
        &self,
        id: &str,
        before: &Login,
        old: &str,
        login: Login,
        key: &str,
    ) -> Result<()> {
        let new = Link::new(login)?;
        // It may be there already, such as after a check that was cut off.
        if !new.signs_in().await? {
            let link = Link::new(before.clone())?;
            let Login { host, user, .. } = before;
            if !link.signs_in().await? {
                return Err(Error::conflict(format!(
                    "Neither the old nor the new key opens {host}. Add this line to the file \
                     .ssh/authorized_keys of {user} there, and check the server again: {key}"
                )));
            }
            let added = change(&link, "add", key, old).await?;
            if added.is_err() || !new.signs_in().await? {
                let removed = change(&link, "remove", key, "").await;
                if !matches!(removed, Ok(Ok(()))) {
                    tracing::warn!("a key that {host} does not take stays there: {removed:?}");
                }
                self.save_step(id, KeyStep::Drop, key).await?;
                let why = added.err().unwrap_or_else(|| {
                    "The server does not let Podnest sign in with it.".to_owned()
                });
                return Err(Error::conflict(format!(
                    "The key was not changed, and the old one still works. {why}"
                )));
            }
        }
        self.save_step(id, KeyStep::Use, key).await
    }

    async fn save_step(&self, id: &str, step: KeyStep, public_key: &str) -> Result<()> {
        let save = SaveKeyStep { id: id.to_owned(), step, public_key: public_key.to_owned() };
        run(&self.cx, &Actor::system("engine"), save).await.map(drop)
    }
}

/// `what` is `add` or `remove`. The inner error is why the server could not do it, and the outer one
/// that nobody knows, such as when the connection broke.
async fn change(
    link: &Link,
    what: &str,
    key: &str,
    old: &str,
) -> Result<std::result::Result<(), String>> {
    let middle = |key: &str| key.split(' ').nth(1).unwrap_or_default().to_owned();
    let settings = [
        ("DO", what),
        ("WHO", &link.login().user),
        ("KEY", &middle(key)),
        ("LINE", key),
        ("OLD", &middle(old)),
    ];
    let mut script: String =
        settings.iter().map(|(name, value)| format!("{name}={}\n", quote(value))).collect();
    script.push_str(SCRIPT);
    let output = link.run("exec sh -s", script.as_bytes(), LIMIT).await?;
    if output.exit_code == 0 {
        return Ok(Ok(()));
    }
    let said = String::from_utf8_lossy(&output.err);
    let last = said.trim().lines().last().unwrap_or("The server gave no reason.");
    Ok(Err(last.chars().filter(|c| !c.is_control()).take(300).collect()))
}
