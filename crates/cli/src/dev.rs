//! `podnest dev`: runs an app on this computer, with its settings and its databases.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::Value;
use tokio::{net::TcpListener, process::Command};

use crate::{
    api::{Client, Connection, EnvVar, Environment, Service, has_code},
    config::{dev_env, own_folder, write_private},
    env_file,
    rewrite::{Route, rewrite},
    target::{AppArg, Target},
    tunnel,
    ui::{confirm, is_person, note, say, secret},
};

#[derive(Args)]
pub struct Dev {
    #[command(flatten)]
    app: AppArg,
    /// Open the production database without asking
    #[arg(long, short)]
    yes: bool,
    /// The command that starts the app. Without it, the script "dev" of package.json
    #[arg(last = true)]
    command: Vec<String>,
}

pub async fn dev(args: Dev) -> Result<u8> {
    let here = env::current_dir()?;
    let Target { client, service, mut folder } = args.app.find().await?;
    let root = folder.as_ref().map_or(&here, |(root, _)| root).clone();
    let (command, at) = command(args.command, &here, &root)?;

    let mut vars = vars(&client, &service, &root).await?;
    let client = Arc::new(client);
    for database in databases(&client, &service, &vars).await? {
        if database.production {
            let known = folder.as_ref().is_some_and(|(_, link)| link.production_is_fine);
            confirm(
                args.yes || known,
                &format!(
                    "{} is the production database. What the app changes here is changed for real. \
                     Use it?",
                    database.name
                ),
            )?;
            if !args.yes
                && !known
                && let Some((root, link)) = &mut folder
            {
                link.production_is_fine = true;
                link.save(root)?;
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local = listener.local_addr()?.port();
        let Connection { host, port, .. } = database.connection;
        for name in rewrite(&mut vars, &Route { host: &host, port, local }) {
            note(format!(
                "{name} is written in a way that podnest cannot change. Set it in {} so that it \
                 uses 127.0.0.1:{local}.",
                dev_env(&root).display()
            ));
        }
        note(format!("{} is at 127.0.0.1:{local} while this runs.", database.name));
        tokio::spawn(tunnel::serve(listener, client.clone(), database.id, database.name));
    }

    note(format!("Starting {} as {}: {}", service.name, client.url(), command.join(" ")));
    run(&command, &at, vars).await
}

/// The command, and the folder to run it in.
fn command(given: Vec<String>, here: &Path, root: &Path) -> Result<(Vec<String>, PathBuf)> {
    if !given.is_empty() {
        return Ok((given, here.to_owned()));
    }
    let folder = [here, root].into_iter().find(|folder| folder.join("package.json").exists());
    let has_dev = |folder: &&Path| {
        let text = fs::read_to_string(folder.join("package.json")).unwrap_or_default();
        let package: Value = serde_json::from_str(&text).unwrap_or_default();
        package["scripts"]["dev"].is_string()
    };
    let folder = folder.filter(has_dev).context(
        "How does this app start? Write the command after two dashes, such as podnest dev -- \
         python app.py",
    )?;
    let locks = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ];
    let lock = |(file, _): &&(&str, &str)| folder.join(file).exists() || root.join(file).exists();
    let program = locks.iter().find(lock).map_or("npm", |(_, program)| program);
    Ok(([program, "run", "dev"].map(str::to_owned).to_vec(), folder.to_owned()))
}

/// What the app gets on the server, with this computer's own values on top.
async fn vars(client: &Client, service: &Service, root: &Path) -> Result<BTreeMap<String, String>> {
    let mut all: Vec<EnvVar> =
        client.list(&format!("/services/{}/env-vars", service.id), &[]).await?;
    // The nearest one counts, so it comes last.
    let far = ["team", "project", "environment", "service"];
    all.sort_by_key(|var| far.iter().position(|scope| *scope == var.scope_type));

    let file = dev_env(root);
    let own_text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => bail!("{} could not be read: {error}", file.display()),
    };
    let own = env_file::read(&own_text);
    let by_name: BTreeMap<_, _> =
        all.into_iter().map(|var| (var.name.clone(), var.value)).collect();
    let mut missing: Vec<_> = by_name
        .iter()
        .filter(|(name, value)| value.is_none() && !own.contains_key(*name))
        .map(|(name, _)| name.clone())
        .collect();
    let mut vars: BTreeMap<_, _> = by_name
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        // This is not production, and tools such as `next dev` stop working if told so.
        .filter(|(name, _)| name != "NODE_ENV")
        .collect();
    if let Some(port) = service.settings["port"].as_u64() {
        vars.entry("PORT".to_owned()).or_insert(port.to_string());
    }
    vars.extend(own);

    if !missing.is_empty() && is_person() {
        note("The server never shows secret values. Type them once, or press Enter to skip:");
        let mut text = own_text;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let mut skipped = Vec::new();
        for name in missing {
            let value = secret(&format!("  {name}"))?;
            if value.is_empty() {
                skipped.push(name);
                continue;
            }
            text.push_str(&env_file::line(&name, &value));
            vars.insert(name, value);
        }
        own_folder(root)?;
        write_private(&file, &text)?;
        missing = skipped;
    }
    if !missing.is_empty() {
        note(format!(
            "Without a value here: {}. The server never shows secrets, so write them in {}.",
            missing.join(", "),
            file.display()
        ));
    }
    Ok(vars)
}

struct Database {
    id: String,
    name: String,
    production: bool,
    connection: Connection,
}

/// The databases next to the app that its env vars name.
async fn databases(
    client: &Client,
    service: &Service,
    vars: &BTreeMap<String, String>,
) -> Result<Vec<Database>> {
    let environment = &*service.environment_id;
    let all: Vec<Service> = client.list("/services", &[("environment_id", environment)]).await?;
    let mut found = Vec::new();
    for database in all.into_iter().filter(|one| one.kind == "database") {
        let path = format!("/databases/{}/connection", database.id);
        let connection: Connection = match client.get(&path).await {
            Ok(connection) => connection,
            Err(error) if has_code(&error, "not_built_yet") || has_code(&error, "forbidden") => {
                note(format!("No tunnel to {}: {error}", database.name));
                continue;
            }
            Err(error) => return Err(error),
        };
        if connection.is_file {
            let folder = connection.folders.iter().find(|folder| folder.service_id == service.id);
            if let Some(folder) = folder {
                note(format!(
                    "The database {} is a file, so there is no tunnel to it. On this computer {} \
                     is a file of your own, or is missing.",
                    database.name, folder.file
                ));
            }
            continue;
        }
        let route = Route { host: &connection.host, port: connection.port, local: 0 };
        if vars.iter().any(|(name, value)| route.is_named_in(name, value)) {
            let Service { id, name, .. } = database;
            found.push(Database { id, name, production: false, connection });
        }
    }
    if !found.is_empty() {
        let environment: Environment = client.get(&format!("/environments/{environment}")).await?;
        for database in &mut found {
            database.production = environment.kind == "production";
        }
    }
    Ok(found)
}

async fn run(command: &[String], at: &Path, vars: BTreeMap<String, String>) -> Result<u8> {
    let mut program = if cfg!(windows) {
        // npm and others are scripts there, which only the shell can start.
        let mut shell = Command::new("cmd");
        shell.arg("/C").arg(&command[0]);
        shell
    } else {
        Command::new(&command[0])
    };
    program.args(&command[1..]).current_dir(at).envs(vars).kill_on_drop(true);
    let mut child =
        program.spawn().with_context(|| format!("{} could not be started", command[0]))?;
    let status = loop {
        tokio::select! {
            status = child.wait() => break status?,
            // The terminal sends Ctrl-C to the app too. The tunnels stay until it has finished.
            _ = tokio::signal::ctrl_c() => {}
        }
    };
    if !status.success() {
        say(format!("The app ended: {status}"));
    }
    Ok(code(status))
}

fn code(status: ExitStatus) -> u8 {
    status.code().and_then(|code| u8::try_from(code).ok()).unwrap_or(u8::from(!status.success()))
}
