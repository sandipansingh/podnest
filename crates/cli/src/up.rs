//! `podnest up`: deploys a folder without Git.

use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use reqwest::Method;
use serde_json::json;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

use crate::{
    api::{Client, Deploy, Environment, Named, Refused, Service},
    config::{Link, Servers},
    pack, target,
    ui::{confirm, note, say},
};

#[derive(Args)]
pub struct Up {
    /// The folder to deploy. Without it, this one
    folder: Option<PathBuf>,
    /// An app that exists: its name or ID. Without it, the app of the folder, or a new one
    #[arg(long, short, conflicts_with_all = ["project", "env", "name", "team"])]
    service: Option<String>,
    /// The project of a new app. It is made if there is none with this name
    #[arg(long)]
    project: Option<String>,
    /// The environment of a new app
    #[arg(long, default_value = "production")]
    env: String,
    /// The name of a new app. Without it, the name of the folder
    #[arg(long)]
    name: Option<String>,
    /// The team of a new project, if you are in several
    #[arg(long)]
    team: Option<String>,
    /// Do not wait until the app is live
    #[arg(long)]
    detach: bool,
    /// Do not ask
    #[arg(long, short)]
    yes: bool,
}

pub async fn up(args: Up) -> Result<()> {
    let start = args.folder.clone().unwrap_or(".".into());
    let start = start.canonicalize().with_context(|| format!("{} not found", start.display()))?;
    if !start.is_dir() {
        bail!("{} is not a folder.", start.display());
    }
    let linked = Link::find(&start)?;
    let (folder, client, service) = match (&args.service, linked) {
        (None, Some((folder, link))) => {
            let client = Client::new(Servers::load()?.choose(Some(&link))?)?;
            let service = target::of_link(&client, &link).await?;
            (folder, client, Some(service))
        }
        (Some(name), _) => {
            let client = Client::new(Servers::load()?.choose(None)?)?;
            let service = target::by_name(&client, name).await?;
            (start, client, Some(service))
        }
        (None, None) => (start, Client::new(Servers::load()?.choose(None)?)?, None),
    };

    let packed = pack::pack(&folder)?;
    if packed.files == 0 {
        bail!("There are no files to deploy in {}.", folder.display());
    }
    for path in &packed.secrets {
        note(format!(
            "{} stays on this computer. Set what the app needs with podnest env set.",
            path.display()
        ));
    }
    for path in &packed.links {
        note(format!("{} was left out, because it leads out of the folder.", path.display()));
    }

    let service = match service {
        Some(service) => {
            take_uploads(&client, &service, args.yes).await?;
            service
        }
        None => new_app(&client, &folder, &args).await?,
    };
    let old = Link::find(&folder)?.filter(|(at, _)| *at == folder).map(|(_, link)| link);
    if old.is_none_or(|old| old.service_id != service.id) {
        let link = Link {
            server: client.url().to_owned(),
            service_id: service.id.clone(),
            production_is_fine: false,
        };
        link.save(&folder)?;
    }

    say(format!("Sending {} files ({}) to {} …", packed.files, size(packed.bytes), service.name));
    let file = tokio::fs::File::from_std(packed.file);
    let deploy = client.upload(&service.id, file).await?.id;
    if args.detach {
        say(format!("Deploy {deploy} has started. podnest deploys shows how it goes."));
        return Ok(());
    }
    follow(&client, &service, &deploy).await
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// An app that gets its code from elsewhere is switched over only if the person wants that.
async fn take_uploads(client: &Client, service: &Service, yes: bool) -> Result<()> {
    if service.kind != "app" {
        bail!(
            "{} is a {}, not an app. Files cannot be deployed to it.",
            service.name,
            service.kind
        );
    }
    let from = match &service.source {
        Some(source) if source.kind == "upload" => return Ok(()),
        Some(source) => source.repo.as_deref().unwrap_or(&source.kind),
        None => "nowhere yet",
    };
    if service.source.is_some() {
        let name = &service.name;
        confirm(
            yes,
            &format!("{name} gets its code from {from}. Use the files of this folder instead?"),
        )?;
    }
    let body = json!({ "source": { "kind": "upload" } });
    client.change(Method::PATCH, &format!("/services/{}", service.id), Some(body)).await?;
    Ok(())
}

async fn new_app(client: &Client, folder: &std::path::Path, args: &Up) -> Result<Service> {
    let folder_name = folder.file_name().and_then(|name| name.to_str());
    let name = args.name.as_deref().or(folder_name).context("Give the app a name with --name.")?;
    let project_name = args.project.as_deref().unwrap_or(name);
    let projects: Vec<Named> = client.list("/projects", &[]).await?;
    let found = find(projects, project_name)?;
    let project_id = match &found {
        Some(project) => {
            let environment = environment(client, &project.id, &args.env).await?;
            let within = [("environment_id", &*environment.id)];
            let services: Vec<Service> = client.list("/services", &within).await?;
            if let Some(service) = services.into_iter().find(|one| one.name == name) {
                let question =
                    format!("Deploy to the app {name} in {project_name}, which exists already?");
                confirm(args.yes, &question)?;
                take_uploads(client, &service, args.yes).await?;
                return Ok(service);
            }
            confirm(args.yes, &format!("Create the app {name} in the project {project_name}?"))?;
            project.id.clone()
        }
        None => {
            confirm(args.yes, &format!("Create the app {name} in a new project {project_name}?"))?;
            let team_id = team(client, args.team.as_deref()).await?;
            let body = json!({ "team_id": team_id, "name": project_name });
            client.post("/projects", Some(body)).await?.id
        }
    };
    let environment = environment(client, &project_id, &args.env).await?;
    let body = json!({
        "environment_id": environment.id,
        "kind": "app",
        "name": name,
        "source": { "kind": "upload" },
    });
    let id = client.post("/services", Some(body)).await?.id;
    client.get(&format!("/services/{id}")).await
}

/// By ID, short name or name.
fn find(all: Vec<Named>, name: &str) -> Result<Option<Named>> {
    let fits = |one: &Named| {
        one.id == name || one.slug.as_deref() == Some(name) || one.name.eq_ignore_ascii_case(name)
    };
    let mut fitting: Vec<_> = all.into_iter().filter(fits).collect();
    if fitting.len() > 1 {
        let ids: Vec<_> = fitting.iter().map(|one| &*one.id).collect();
        bail!("{name} fits several. Use one of these IDs: {}.", ids.join(", "));
    }
    Ok(fitting.pop())
}

async fn environment(client: &Client, project_id: &str, name: &str) -> Result<Environment> {
    let all: Vec<Environment> = client.list("/environments", &[("project_id", project_id)]).await?;
    let names: Vec<_> = all.iter().map(|one| one.name.clone()).collect();
    let found = all.into_iter().find(|one| one.id == name || one.name.eq_ignore_ascii_case(name));
    found.with_context(|| {
        format!("There is no environment {name}. The project has: {}.", names.join(", "))
    })
}

async fn team(client: &Client, name: Option<&str>) -> Result<String> {
    let mut teams: Vec<Named> = client.list("/teams", &[]).await?;
    if let Some(name) = name {
        let team = find(teams, name)?.with_context(|| format!("There is no team {name}."))?;
        return Ok(team.id);
    }
    match teams.len() {
        1 => Ok(teams.remove(0).id),
        0 => bail!("You are not in a team yet."),
        _ => {
            let names: Vec<_> = teams.iter().map(|team| &*team.name).collect();
            bail!("Choose a team with --team: {}.", names.join(", "))
        }
    }
}

/// Shows a deploy until it is over.
pub async fn follow(client: &Client, service: &Service, deploy_id: &str) -> Result<()> {
    // The state counts. A server that cannot show the log is no reason to stop.
    let mut logs = client.logs(&format!("/deploys/{deploy_id}/logs")).await.ok();
    let mut tick = interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut state = String::new();
    let mut ready_since = None;
    let mut silent_since = None;
    loop {
        tokio::select! {
            line = next(&mut logs) => {
                match line {
                    Some(line) => say(line),
                    None => logs = None,
                }
                continue;
            }
            _ = tick.tick() => {}
        }
        let deploy: Deploy = match client.get(&format!("/deploys/{deploy_id}")).await {
            Ok(deploy) => deploy,
            // Podnest may be restarting for an update. The deploy goes on after that.
            Err(error) if may_come_back(&error) => {
                let since = *silent_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(120) {
                    return Err(error.context("The deploy may still go on"));
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        silent_since = None;
        if deploy.state != state {
            state.clone_from(&deploy.state);
            if matches!(&*state, "building" | "starting" | "checking") {
                note(format!("— {state}"));
            }
        }
        match &*deploy.state {
            "failed" | "canceled" => {
                drain(&mut logs).await;
                let reason = deploy.reason.unwrap_or_else(|| "No reason was given.".to_owned());
                return Err(anyhow!("Deploy {} {}: {reason}", deploy.number, deploy.state));
            }
            "ready" if deploy.live => {
                drain(&mut logs).await;
                // Somebody may have stopped it before or meanwhile. The deploy is fine either way.
                let now = client.get::<Service>(&format!("/services/{}", service.id)).await;
                if now.is_ok_and(|now| now.stopped) {
                    say(format!(
                        "Deploy {} is ready, but {} is stopped. podnest start shows it to visitors.",
                        deploy.number, service.name
                    ));
                    return Ok(());
                }
                let url = service.url.as_deref().unwrap_or(&service.name);
                say(format!("Live: {url}"));
                return Ok(());
            }
            "ready" => {
                let now: Service = client.get(&format!("/services/{}", service.id)).await?;
                if now.auto_deploy_paused_at.is_some() {
                    drain(&mut logs).await;
                    say(format!(
                        "Deploy {} is ready, but not live: new deploys wait since the last \
                         rollback. Make it live with podnest resume.",
                        deploy.number
                    ));
                    return Ok(());
                }
                let since = *ready_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(60) {
                    say(format!(
                        "Deploy {} is ready, but not live. podnest deploys shows which one is.",
                        deploy.number
                    ));
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}

fn may_come_back(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<Refused>() {
        Some(refused) => refused.status.is_server_error() && refused.code != "not_built_yet",
        None => true,
    }
}

async fn next(logs: &mut Option<crate::api::Logs>) -> Option<String> {
    match logs {
        Some(logs) => logs.next().await,
        None => std::future::pending().await,
    }
}

/// The last lines can arrive after the state.
async fn drain(logs: &mut Option<crate::api::Logs>) {
    if let Some(logs) = logs {
        let rest = async {
            while let Some(line) = logs.next().await {
                say(line);
            }
        };
        let _ = timeout(Duration::from_secs(2), rest).await;
    }
}
