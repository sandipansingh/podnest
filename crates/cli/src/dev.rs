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
    api::{Client, Connection, EnvVar, Environment, FromDatabase, Refused, Service, has_code},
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
    let mut from = BTreeMap::new();
    for var in &all {
        // A nearer one of the same name can be an ordinary one.
        from.remove(&var.name);
        if let Some(database) = &var.database {
            from.insert(var.name.clone(), database.clone());
        }
    }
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

    let connected = connected(client, &from, &mut missing, &mut vars).await?;
    if !(missing.is_empty() && connected.is_empty()) && is_person() {
        note("The server never shows secret values. Type them once, or press Enter to skip:");
        let mut text = own_text;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let mut skipped = Vec::new();
        let mut keep = |name: String, value: String| {
            text.push_str(&env_file::line(&name, &value));
            vars.insert(name, value);
        };
        for name in missing {
            let value = secret(&format!("  {name}"))?;
            if value.is_empty() { skipped.push(name) } else { keep(name, value) }
        }
        for Connected { database, connection, waiting } in connected {
            let names: Vec<_> = waiting.iter().map(|(name, _)| &**name).collect();
            let question = format!("  Password of {database}, for {}", names.join(", "));
            let password = secret(&question)?;
            for (name, part) in waiting {
                match value_of(&connection, &part, Some(&password)) {
                    Some(value) if !password.is_empty() => keep(name, value),
                    _ => skipped.push(name),
                }
            }
        }
        own_folder(root)?;
        write_private(&file, &text)?;
        missing = skipped;
    } else {
        missing.extend(connected.into_iter().flat_map(|one| one.waiting).map(|(name, _)| name));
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

/// A database that a person connected to the app.
struct Connected {
    database: String,
    connection: Connection,
    /// The env vars that need its password, and what each one holds.
    waiting: Vec<(String, String)>,
}

/// Takes out of `missing` what comes from a connected database, because there only the password is
/// a secret. What needs no password goes into `vars`.
async fn connected(
    client: &Client,
    from: &BTreeMap<String, FromDatabase>,
    missing: &mut Vec<String>,
    vars: &mut BTreeMap<String, String>,
) -> Result<Vec<Connected>> {
    let mut all: BTreeMap<&str, Option<Connected>> = BTreeMap::new();
    let mut left = Vec::new();
    for name in missing.drain(..) {
        let Some(FromDatabase { database_id, part }) = from.get(&name) else {
            left.push(name);
            continue;
        };
        if !all.contains_key(&**database_id) {
            all.insert(database_id, read_connected(client, database_id).await?);
        }
        let Some(Some(one)) = all.get_mut(&**database_id) else {
            left.push(name);
            continue;
        };
        if let Some(value) = value_of(&one.connection, part, None) {
            vars.insert(name, value);
        } else if value_of(&one.connection, part, Some("")).is_some() {
            one.waiting.push((name, part.clone()));
        } else {
            left.push(name);
        }
    }
    *missing = left;
    Ok(all.into_values().flatten().filter(|one| !one.waiting.is_empty()).collect())
}

/// Nothing if this key may not see it, or if it is gone.
async fn read_connected(client: &Client, id: &str) -> Result<Option<Connected>> {
    let read = async {
        let Service { name: database, .. } = client.get(&format!("/services/{id}")).await?;
        let connection = client.get(&format!("/databases/{id}/connection")).await?;
        anyhow::Ok(Connected { database, connection, waiting: Vec::new() })
    };
    match read.await {
        Ok(one) => Ok(Some(one)),
        Err(error) if error.is::<Refused>() => Ok(None),
        Err(error) => Err(error),
    }
}

/// What an env var of a connected database holds. Nothing if it needs the password and there is
/// none, or if this kind of database makes it in another way.
fn value_of(connection: &Connection, part: &str, password: Option<&str>) -> Option<String> {
    match part {
        "host" => Some(connection.host.clone()),
        "port" => Some(connection.port.to_string()),
        "username" => connection.username.clone(),
        "name" => connection.database_name.clone(),
        "password" => password.map(str::to_owned),
        "url" => {
            let (before, after) = connection.url_without_password.split_once(":PASSWORD@")?;
            Some(format!("{before}:{}@{after}", in_address(password?)))
        }
        _ => None,
    }
}

/// A password as an address holds it.
fn in_address(password: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
    password
        .bytes()
        .map(|byte| if plain(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(url: &str) -> Connection {
        serde_json::from_value(serde_json::json!({
            "host": "main-db", "port": 5432, "username": "shop", "database_name": "orders",
            "url_without_password": url
        }))
        .unwrap()
    }

    #[test]
    fn only_what_holds_the_password_waits_for_it() {
        let postgres = connection("postgres://shop:PASSWORD@main-db:5432/orders");
        let value = |part, password| value_of(&postgres, part, password);
        assert_eq!(value("host", None).unwrap(), "main-db");
        assert_eq!(value("port", None).unwrap(), "5432");
        assert_eq!(value("username", None).unwrap(), "shop");
        assert_eq!(value("name", None).unwrap(), "orders");
        assert_eq!((value("url", None), value("password", None)), (None, None));
        assert_eq!(value("password", Some("a/b@c")).unwrap(), "a/b@c");
        assert_eq!(
            value("url", Some("a/b@c")).unwrap(),
            "postgres://shop:a%2Fb%40c@main-db:5432/orders"
        );
    }

    #[test]
    fn an_address_without_a_place_for_the_password_is_asked_as_a_whole() {
        assert_eq!(value_of(&connection("http://main-db:8080"), "url", Some("x")), None);
    }
}
