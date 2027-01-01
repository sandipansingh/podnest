//! Puts another key of Podnest on a server. The old one goes only after the new one has signed in,
//! so Podnest never locks itself out.

use std::time::Duration;

use anyhow::Context;
use podnest_actions::{
    Actor,
    areas::servers::{Credentials, KeyStep, SaveKeyStep, Tried},
    run,
};
use podnest_core::{Error, Result};
use podnest_db::entities::servers;

use super::{
    Servers,
    link::{Link, Login, quote},
};

const SCRIPT: &str = include_str!("new_key.sh");
const LIMIT: Duration = Duration::from_secs(30);

impl Servers {
    /// Does what is left of a change of the key. Nothing, for most servers.
    pub(super) async fn change_key(&self, row: servers::Model) -> Result<servers::Model> {
        let credentials = Credentials::open(&self.cx.secrets, &row)?;
        let Some(next) = &credentials.next else { return Ok(row) };
        let now = self.login(&row, &credentials).await?.context("a server with a known key")?;
        let new = Login { private_key: next.private_key.clone(), ..now.clone() };
        self.try_key(&row.id, now, &credentials.public_key, new, &next.public_key).await?;
        self.row(&row.id).await
    }

    /// Takes old keys off the server. One that still opens it stays on the list, so each check tries
    /// again and says so.
    pub(super) async fn remove_old_keys(&self, row: &servers::Model) -> Result<()> {
        let credentials = Credentials::open(&self.cx.secrets, row)?;
        if credentials.retired.is_empty() {
            return Ok(());
        }
        let now = self.login(row, &credentials).await?.context("a server with a known key")?;
        let (link, host) = (Link::new(now.clone())?, &now.host);
        for old in credentials.retired {
            let key = &old.public_key;
            let removed = change(&link, "remove", key, "").await?;
            let why = match removed {
                Err(why) => format!("could not be removed ({why})"),
                Ok(_) => {
                    let old = Login { private_key: old.private_key, ..now.clone() };
                    if !Link::new(old)?.signs_in().await? {
                        self.save_step(&row.id, KeyStep::Removed, key, None).await?;
                        continue;
                    }
                    "still opens the server from another place".to_owned()
                }
            };
            return Err(Error::conflict(format!(
                "Podnest uses the new key now, but the old one {why}. Take it off {host} yourself, \
                 then check the server again: {key}"
            )));
        }
        Ok(())
    }

    async fn try_key(
        &self,
        id: &str,
        before: Login,
        old: &str,
        login: Login,
        key: &str,
    ) -> Result<()> {
        let tried = Tried {
            host: before.host.clone(),
            port: before.port.into(),
            username: before.user.clone(),
            host_key: before.host_key.clone(),
        };
        let (link, new) = (Link::new(before)?, Link::new(login)?);
        let (host, user) = (&tried.host, &tried.username);
        // The old one first: SSH servers soon lock out an address whose keys they do not know.
        if link.signs_in().await? {
            let added = change(&link, "add", key, old).await?;
            if added.is_err() || !new.works().await? {
                // It may have been there before, for somebody else.
                if added != Ok(Did::Nothing) {
                    let removed = change(&link, "remove", key, "").await;
                    if !matches!(removed, Ok(Ok(_))) {
                        tracing::warn!("a key that {host} does not take stays there: {removed:?}");
                    }
                }
                self.save_step(id, KeyStep::Drop, key, None).await?;
                let why = added.err().unwrap_or_else(|| {
                    "With the new one, Podnest could not sign in or not run commands as the \
                     administrator."
                        .to_owned()
                });
                return Err(Error::conflict(format!(
                    "The key was not changed, and the old one still works. {why}"
                )));
            }
        } else if !new.works().await? {
            return Err(Error::conflict(format!(
                "Neither the old nor the new key opens {host}. Add this line to the file \
                 .ssh/authorized_keys of {user} there, and check the server again: {key}"
            )));
        }
        self.save_step(id, KeyStep::Use, key, Some(tried)).await
    }

    async fn save_step(
        &self,
        id: &str,
        step: KeyStep,
        public_key: &str,
        tried: Option<Tried>,
    ) -> Result<()> {
        let (id, public_key) = (id.to_owned(), public_key.to_owned());
        let save = SaveKeyStep { id, step, public_key, tried };
        run(&self.cx, &Actor::system("engine"), save).await.map(drop)
    }
}

/// What the script did.
#[derive(Debug, PartialEq, Eq)]
enum Did {
    Something,
    /// The line was there already.
    Nothing,
}

/// `what` is `add` or `remove`. The inner error is why the server could not do it, and the outer one
/// that nobody knows, such as when the connection broke.
async fn change(
    link: &Link,
    what: &str,
    key: &str,
    old: &str,
) -> Result<std::result::Result<Did, String>> {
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
        let there = output.out == b"there\n";
        return Ok(Ok(if there { Did::Nothing } else { Did::Something }));
    }
    let said = String::from_utf8_lossy(&output.err);
    let last = said.trim().lines().last().unwrap_or("The server gave no reason.");
    Ok(Err(last.chars().filter(|c| !c.is_control()).take(300).collect()))
}
