//! Which app a command is about.

use std::{env, path::PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::{
    api::{Client, Service},
    config::{Link, Servers},
};

#[derive(Args)]
pub struct AppArg {
    /// The app: its name or ID. Without it, the app of this folder
    #[arg(long, short, global = true, value_name = "NAME")]
    pub service: Option<String>,
}

/// The app of a command, and the server it is on.
pub struct Target {
    pub client: Client,
    pub service: Service,
    /// The app's folder and its link, unless the app was chosen by name.
    pub folder: Option<(PathBuf, Link)>,
}

/// Without an app: the server of this folder, or the one that was signed in to last.
pub fn client() -> Result<Client> {
    let link = Link::find(&env::current_dir()?)?;
    Client::new(Servers::load()?.choose(link.as_ref().map(|(_, link)| link))?)
}

impl AppArg {
    pub async fn find(&self) -> Result<Target> {
        if let Some(name) = &self.service {
            let client = client()?;
            let service = by_name(&client, name).await?;
            return Ok(Target { client, service, folder: None });
        }
        let folder = Link::find(&env::current_dir()?)?;
        let (_, link) = folder.as_ref().context(
            "This folder does not belong to an app yet. Run podnest up to deploy it, podnest link \
             <name> to choose an app, or add --service <name>.",
        )?;
        let client = Client::new(Servers::load()?.choose(Some(link))?)?;
        let service = of_link(&client, link).await?;
        Ok(Target { client, service, folder })
    }
}

pub async fn of_link(client: &Client, link: &Link) -> Result<Service> {
    client.get(&format!("/services/{}", link.service_id)).await.map_err(|error| {
        if crate::api::has_code(&error, "not_found") {
            let message = "The app of this folder no longer exists, or you may not see it. Choose \
                           another one with podnest link <name>.";
            return anyhow::anyhow!(message);
        }
        error
    })
}

/// By ID, short name or name. Only one may fit.
pub async fn by_name(client: &Client, name: &str) -> Result<Service> {
    let all = client.list("/services", &[]).await?;
    pick(all, name, "app")
}

/// Like `by_name`, but an app with the same name is not in the way.
pub async fn database_by_name(client: &Client, name: &str) -> Result<Service> {
    let mut all: Vec<Service> = client.list("/services", &[]).await?;
    all.retain(|one| one.kind == "database");
    pick(all, name, "database")
}

fn pick(mut all: Vec<Service>, name: &str, what: &str) -> Result<Service> {
    if let Some(exact) = all.iter().position(|one| one.id == name || one.slug == name) {
        return Ok(all.swap_remove(exact));
    }
    all.retain(|one| one.name.eq_ignore_ascii_case(name));
    match all.len() {
        0 => bail!("There is no {what} named {name}. podnest list shows all."),
        1 => Ok(all.remove(0)),
        _ => {
            let slugs: Vec<_> = all.iter().map(|one| &*one.slug).collect();
            bail!("Several {what}s are named {name}. Use one of: {}.", slugs.join(", "))
        }
    }
}
