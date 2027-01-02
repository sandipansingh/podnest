//! The small commands.

use std::env;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use reqwest::Method;
use serde_json::{Value, json};

use crate::{
    api::{Changed, Client, Deploy, EnvVar, Service, part},
    config::{Link, Login, Servers, address},
    target::{self, AppArg, Target},
    ui::{confirm, note, say, secret, table},
    up,
};

#[derive(Args)]
pub struct SignIn {
    /// The address of your dashboard, such as deploy.example.com
    address: String,
    /// Allow an address without encryption
    #[arg(long)]
    allow_http: bool,
}

pub async fn login(args: SignIn) -> Result<()> {
    let url = address(&args.address, args.allow_http)?;
    note(format!("Make an API key in the dashboard at {url} and paste it here."));
    let key = secret("API key")?.trim().to_owned();
    if key.is_empty() {
        bail!("The API key is empty.");
    }
    let login = Login { url: url.clone(), key };
    let client = Client::new(login.clone())?;
    client.get::<Value>("/system/version").await?;
    Servers::load()?.add(login)?;
    say(format!("Signed in to {url}."));
    Ok(())
}

pub fn logout(server: Option<String>) -> Result<()> {
    let server = server.map(|server| address(&server, true)).transpose()?;
    match Servers::load()?.remove(server.as_deref())? {
        Some(url) => say(format!(
            "The key for {url} is gone from this computer. Delete it in the dashboard too if you no \
             longer need it."
        )),
        None => say("You were not signed in."),
    }
    Ok(())
}

pub fn use_server(server: &str) -> Result<()> {
    let url = address(server, true)?;
    Servers::load()?.choose_current(url.clone())?;
    say(format!("podnest now works with {url}."));
    Ok(())
}

pub async fn link(name: &str) -> Result<()> {
    let folder = env::current_dir()?;
    let client = Client::new(Servers::load()?.choose(None)?)?;
    let service = target::by_name(&client, name).await?;
    let link =
        Link { server: client.url().to_owned(), service_id: service.id, production_is_fine: false };
    link.save(&folder)?;
    say(format!("This folder now belongs to {}.", service.name));
    Ok(())
}

pub async fn list(as_json: bool) -> Result<()> {
    let client = target::client()?;
    let all: Vec<Value> = client.list("/services", &[]).await?;
    if as_json {
        say(serde_json::to_string_pretty(&all)?);
        return Ok(());
    }
    if all.is_empty() {
        say("Nothing is here yet. podnest up deploys the folder you are in.");
        return Ok(());
    }
    let row = |value: &Value| {
        let service: Service = serde_json::from_value(value.clone())?;
        anyhow::Ok(vec![service.slug, service.kind, service.name, service.url.unwrap_or_default()])
    };
    let mut rows = vec![["ID", "KIND", "NAME", "ADDRESS"].map(str::to_owned).to_vec()];
    for value in &all {
        rows.push(row(value)?);
    }
    table(&rows);
    Ok(())
}

pub async fn open(app: &AppArg) -> Result<()> {
    let Target { service, .. } = app.find().await?;
    let url = service.url.with_context(|| format!("{} has no web address.", service.name))?;
    say(&url);
    let (program, args): (&str, &[&str]) = if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    // On a server there is no browser. The address is printed anyway.
    let _ = tokio::process::Command::new(program).args(args).arg(&url).spawn();
    Ok(())
}

pub async fn logs(app: &AppArg) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    // Otherwise it waits without a word. A key that may not see deploys still gets the log.
    if service.kind == "app"
        && let Ok(deploys) = deploys_of(&client, &service).await
        && !deploys.iter().any(|deploy| deploy.live)
    {
        note(format!(
            "No version of {} is live yet. Its log shows here once one is.",
            service.name
        ));
    }
    let mut logs = client.logs(&format!("/services/{}/logs", service.id)).await?;
    while let Some(line) = logs.next().await {
        say(line);
    }
    Ok(())
}

#[derive(Subcommand)]
pub enum Env {
    /// Set env vars, as NAME=value. With only NAME, asks for the value without showing it
    Set {
        #[arg(required = true, value_name = "NAME[=VALUE]")]
        vars: Vec<String>,
        /// Show the value to everyone who can see the app. Without it, it is a secret
        #[arg(long)]
        plain: bool,
    },
    /// Remove env vars
    Unset {
        #[arg(required = true, value_name = "NAME")]
        names: Vec<String>,
    },
}

pub async fn env(app: &AppArg, change: Option<Env>, as_json: bool) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    let path = format!("/services/{}/env-vars", service.id);
    let raw: Vec<Value> = client.list(&path, &[]).await?;
    let all: Vec<EnvVar> =
        raw.iter().cloned().map(serde_json::from_value).collect::<Result<_, _>>()?;
    let own = |name: &str| all.iter().find(|var| var.name == name && var.scope_type == "service");
    match change {
        None if as_json => say(serde_json::to_string_pretty(&raw)?),
        None => {
            let mut rows = vec![["NAME", "VALUE", "FROM"].map(str::to_owned).to_vec()];
            rows.extend(all.iter().map(|var| {
                let hidden = match &var.database {
                    Some(_) => "(from a database)",
                    None if var.secret => "(secret)",
                    None => "",
                };
                let value = var.value.as_deref().unwrap_or(hidden).escape_debug().to_string();
                vec![var.name.clone(), value, var.scope_type.clone()]
            }));
            table(&rows);
        }
        Some(Env::Set { vars, plain }) => {
            let hidden = vars.iter().filter(|var| !var.contains('=')).count();
            if hidden > 1 && !crate::ui::is_person() {
                bail!("In a script, only one value can be read from the input at a time.");
            }
            // All values are known before the first one is sent.
            let mut values = Vec::new();
            for var in &vars {
                values.push(match var.split_once('=') {
                    Some((name, value)) => (name, value.to_owned()),
                    None => (&**var, secret(&format!("Value of {var}"))?),
                });
            }
            for (name, value) in values {
                let mut body = json!({ "value": value });
                if plain {
                    body["secret"] = json!(false);
                }
                let done = if let Some(var) = own(name) {
                    client.change(Method::PATCH, &format!("{path}/{}", var.id), Some(body)).await?
                } else {
                    body["name"] = json!(name);
                    client.post(&path, Some(body)).await?
                };
                changed(&format!("{name} is set."), &done);
            }
            say("The next deploy uses it.");
        }
        Some(Env::Unset { names }) => {
            for name in names {
                let Some(var) = own(&name) else {
                    match all.iter().find(|var| var.name == name) {
                        Some(var) => bail!(
                            "{name} belongs to the {}, not to this app alone. Remove it in the \
                             dashboard.",
                            var.scope_type
                        ),
                        None => bail!("There is no env var {name}."),
                    }
                };
                let one = format!("{path}/{}", var.id);
                let done = client.change(Method::DELETE, &one, None).await?;
                changed(&format!("{name} is removed."), &done);
            }
            say("The next deploy uses it.");
        }
    }
    Ok(())
}

fn changed(what: &str, done: &Changed) {
    say(format!("{what} Take it back with podnest undo {}", done.audit_event_id));
}

/// Starts, stops or restarts an app.
pub async fn power(app: &AppArg, verb: &str, past: &str) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    let done = client.post(&format!("/services/{}/{verb}", service.id), None).await?;
    let what = format!("{} {past}.", service.name);
    // The server has no way back from a restart.
    if verb == "restart" {
        say(what)
    } else {
        changed(&what, &done)
    }
    Ok(())
}

async fn deploys_of(client: &Client, service: &Service) -> Result<Vec<Deploy>> {
    client.first("/deploys", &[("service_id", &service.id)], 100).await
}

pub async fn deploys(app: &AppArg, as_json: bool) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    if as_json {
        let all: Vec<Value> = client.first("/deploys", &[("service_id", &service.id)], 100).await?;
        say(serde_json::to_string_pretty(&all)?);
        return Ok(());
    }
    let mut rows = vec![["NUMBER", "STATE", "ABOUT"].map(str::to_owned).to_vec()];
    rows.extend(deploys_of(&client, &service).await?.into_iter().map(|deploy| {
        let state = if deploy.live { "live".to_owned() } else { deploy.state };
        let about = deploy.reason.or(deploy.commit_message).unwrap_or_default();
        vec![deploy.number.to_string(), state, about.lines().next().unwrap_or_default().to_owned()]
    }));
    table(&rows);
    Ok(())
}

pub async fn deploy(app: &AppArg, commit: Option<String>, detach: bool) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    let body = json!({ "commit_sha": commit });
    let id = client.post(&format!("/services/{}/deploys", service.id), Some(body)).await?.id;
    if detach {
        say(format!("Deploy {id} has started."));
        return Ok(());
    }
    up::follow(&client, &service, &id).await
}

async fn numbered(client: &Client, service: &Service, number: i64) -> Result<Deploy> {
    let all = deploys_of(client, service).await?;
    all.into_iter().find(|deploy| deploy.number == number).with_context(|| {
        format!(
            "{} has no deploy {number} among its last 100. podnest deploys shows them.",
            service.name
        )
    })
}

pub async fn cancel(app: &AppArg, number: i64) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    let deploy = numbered(&client, &service, number).await?;
    client.post(&format!("/deploys/{}/cancel", deploy.id), None).await?;
    say(format!("Deploy {number} is stopped."));
    Ok(())
}

pub async fn rollback(app: &AppArg, number: i64, yes: bool) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    let deploy = numbered(&client, &service, number).await?;
    let question = format!("Show visitors deploy {number} of {} again?", service.name);
    confirm(yes, &question)?;
    client.post(&format!("/deploys/{}/rollback", deploy.id), Some(json!({}))).await?;
    say(format!(
        "{} goes back to deploy {number}. New deploys wait until you run podnest resume.",
        service.name
    ));
    Ok(())
}

pub async fn resume(app: &AppArg, wait: bool) -> Result<()> {
    let Target { client, service, .. } = app.find().await?;
    let body = json!({ "publish_newest": !wait });
    client.post(&format!("/services/{}/resume", service.id), Some(body)).await?;
    say(if wait {
        "New deploys go live by themselves again."
    } else {
        "The newest deploy goes live, and new ones do so by themselves again."
    });
    Ok(())
}

pub async fn undo(id: &str) -> Result<()> {
    let client = target::client()?;
    let done = client.post(&format!("/audit-events/{}/undo", part(id)), None).await?;
    changed("The change is taken back.", &done);
    Ok(())
}

/// Prints nothing to the output by itself, because the AI app reads that.
pub async fn mcp(server: Option<String>) -> Result<()> {
    // Not the key of `podnest login`: with that one, changes would not wait for approval. And not
    // an argument, because others on this computer can see those.
    let key = env::var("PODNEST_API_KEY").context(
        "Set PODNEST_API_KEY to a key that was made for an AI in the dashboard. The key of podnest \
         login is never used here.",
    )?;
    let server = server.or_else(|| env::var("PODNEST_URL").ok());
    let server = server.context("Add the address of your dashboard, or set PODNEST_URL.")?;
    let server = address(&server, false)?;
    Ok(podnest_mcp::run(&server, key.into()).await?)
}

pub async fn api(method: &str, path: &str, body: Option<&str>) -> Result<()> {
    let method = Method::from_bytes(method.to_uppercase().as_bytes())?;
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    if !path.starts_with('/') {
        bail!("The path must start with a slash, such as /projects.");
    }
    let body = body.map(serde_json::from_str).transpose().context("The body is not valid JSON")?;
    let text = target::client()?.raw(method, path, body).await?;
    // Easier to read. What is not JSON stays as it is.
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => say(serde_json::to_string_pretty(&value)?),
        Err(_) => say(text),
    }
    Ok(())
}
