//! Turns a Dokploy project into what Podnest creates, with a note for everything that is
//! different here or cannot come over. A note never holds a value of an env var or a password.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use podnest_actions::areas::{
    compose::{Stack, Web, project_path},
    databases::{Limits, version_of},
    imports::{
        Found, FoundDomain, FoundEnvironment, FoundMount, FoundProject, FoundService, FoundVar,
        MOST_PLACES, MountKind, What,
    },
    services::SourceSpec,
};
use podnest_core::{Error, Result};
use podnest_db::kinds::SourceKind;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::env::{Env, Room};
use crate::routes::imports::{BUILT_BY_RAILPACK, VALKEY, add_copies, add_stage, is_valkey};

/// The file changes with every version of Dokploy, so nothing in it has to be there.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Export {
    pub project: Row,
    pub environments: Vec<Row>,
    pub services: Vec<Row>,
    pub tags: Vec<Row>,
}

/// One row of Dokploy's database.
#[derive(Default, Deserialize)]
#[serde(transparent)]
pub struct Row(Map<String, Value>);

impl Row {
    /// Empty texts count as missing.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.0.get(name)?.as_str().filter(|text| !text.trim().is_empty())
    }

    fn owned(&self, name: &str) -> Option<String> {
        self.text(name).map(|text| text.trim().to_owned())
    }

    fn yes(&self, name: &str) -> bool {
        self.0.get(name) == Some(&Value::Bool(true))
    }

    /// Dokploy saves most numbers as text.
    fn number(&self, name: &str) -> Option<u64> {
        let value = self.0.get(name)?;
        value.as_u64().or_else(|| value.as_str()?.trim().parse().ok())
    }

    fn port(&self, name: &str) -> Option<u16> {
        self.number(name).and_then(|port| u16::try_from(port).ok()).filter(|port| *port > 0)
    }

    fn texts(&self, name: &str) -> Vec<String> {
        let list = self.0.get(name).and_then(Value::as_array).into_iter().flatten();
        list.filter_map(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned).collect()
    }

    fn rows(&self, name: &str) -> Vec<Self> {
        let list = self.0.get(name).and_then(Value::as_array).into_iter().flatten();
        list.filter_map(Value::as_object).map(|row| Self(row.clone())).collect()
    }
}

pub fn describe(export: &Export) -> Result<Found> {
    if export.environments.len() + export.services.len() > MOST_PLACES {
        let message = "This project has too many services for one import.";
        return Err(Error::invalid("export", message));
    }
    let project = Env::read(export.project.text("env"));
    let mut environments: Vec<_> = export
        .environments
        .iter()
        .map(|row| FoundEnvironment {
            name: row.owned("name").unwrap_or_default(),
            production: row.yes("isDefault"),
            ..Default::default()
        })
        .collect();
    if environments.is_empty() {
        environments.push(FoundEnvironment { name: "production".into(), ..Default::default() });
    }
    let shared: Vec<_> = export.environments.iter().map(|row| Env::read(row.text("env"))).collect();
    let nothing = Env::default();
    let mut room = Room::default();
    for row in &export.services {
        let id = row.text("environmentId");
        let place =
            export.environments.iter().position(|one| one.text("environmentId") == id).unwrap_or(0);
        let scopes =
            Scopes { project: &project, environment: shared.get(place).unwrap_or(&nothing) };
        environments[place].services.push(service(row, &scopes, &mut room)?);
    }
    let mut found = FoundProject {
        name: export.project.owned("name").unwrap_or_default(),
        environments,
        ..Default::default()
    };
    if !project.is_empty() || shared.iter().any(|env| !env.is_empty()) {
        found.notes.push(
            "Env vars of the project and its environments are filled in where a service refers to \
             them. They are not created as shared env vars."
                .into(),
        );
    }
    if !export.tags.is_empty() {
        found.notes.push("Tags are not brought over.".into());
    }
    Ok(Found {
        from_podnest: false,
        from: "Dokploy".into(),
        projects: vec![found],
        notes: vec![
            "What is in databases and volumes is not in the file. Databases start empty.".into(),
            "Backups, scheduled tasks and earlier deploys are not in the file.".into(),
            "Access to private code and images is not in the file. Connect it here, and choose it \
             in each app that needs it."
                .into(),
            "Without a memory limit there, an app gets 512 MB here, and a database 1024 MB.".into(),
            "Nothing is deployed yet, and nothing changes on the old server.".into(),
        ],
    })
}

struct Scopes<'a> {
    project: &'a Env,
    environment: &'a Env,
}

fn service(row: &Row, scopes: &Scopes, room: &mut Room) -> Result<FoundService> {
    let name = row.owned("name").or_else(|| row.owned("appName")).unwrap_or_default();
    let mut notes = Vec::new();
    let mut found = match row.text("kind").unwrap_or_default() {
        "application" => FoundService::new(name, app(row, &mut notes)),
        "compose" => FoundService::new(name, compose(row, &mut notes)),
        "postgres" => database(name, "postgres", row, &mut notes),
        "mysql" => database(name, "mysql", row, &mut notes),
        "mariadb" => database(name, "mariadb", row, &mut notes),
        "mongo" => database(name, "mongodb", row, &mut notes),
        "redis" => database(name, "redis", row, &mut notes),
        "libsql" => database(name, "libsql", row, &mut notes),
        _ => {
            let reason = "Podnest does not know this kind of service.".into();
            FoundService::new(name, What::LeftOut { kind: "service".into(), reason })
        }
    };
    found.notes = notes;
    found.old_address = row.owned("appName");
    found.mounts = row.rows("mounts").iter().filter_map(mount).collect();
    if let What::Compose { stack, source: None, .. } = &mut found.what {
        stack_files(stack, row, &mut found.mounts);
    }
    if matches!(found.what, What::App { .. } | What::Compose { .. }) {
        found.env = env(row, scopes, room, &mut found.notes)?;
        found.domains = domains(row, &mut found.notes);
        found.protected = !row.rows("security").is_empty()
            || row
                .rows("domains")
                .iter()
                .any(|domain| domain.yes("forwardAuthEnabled") || has_rules(domain));
    }
    Ok(found)
}

fn env(
    row: &Row,
    scopes: &Scopes,
    room: &mut Room,
    notes: &mut Vec<String>,
) -> Result<Vec<FoundVar>> {
    let mut all = Vec::new();
    let mut names = BTreeSet::new();
    // The build ones come last: with the same name, the one of the running app counts.
    for (field, only_build) in [("env", false), ("buildSecrets", true), ("buildArgs", true)] {
        let read = Env::read(row.text(field));
        let (vars, left_out) = read.resolve(scopes.project, scopes.environment, room)?;
        notes.extend(left_out);
        let mut added = false;
        for var in vars {
            if names.insert(var.name.clone()) {
                all.push(var);
                added = true;
            }
        }
        if only_build && added {
            let what = if field == "buildArgs" { "build arguments" } else { "build secrets" };
            notes.push(format!(
                "Its {what} are env vars here, so the running app sees them too. A Dockerfile has \
                 to read them as build secrets."
            ));
        }
    }
    Ok(all)
}

fn app(row: &Row, notes: &mut Vec<String>) -> What {
    let mut source = source(row, notes);
    let mut settings = BTreeMap::new();
    let from_image = row.text("sourceType") == Some("docker");
    if !from_image {
        let build = build(row, source.as_mut(), notes);
        if let Some(build) = build {
            settings.insert("build".to_owned(), build);
        }
    }

    let mut ports: Vec<_> = row.rows("domains").iter().filter_map(|one| one.port("port")).collect();
    ports.dedup();
    if let Some(port) = ports.first() {
        settings.insert("port".to_owned(), json!(port));
    }
    if ports.iter().any(|port| port != &ports[0]) {
        notes.push(format!(
            "Its domains led to several ports. Here visitors reach only port {}.",
            ports[0]
        ));
    }

    let args = row.texts("args");
    match (row.owned("command"), args.is_empty()) {
        (Some(command), true) => {
            settings.insert("start_command".to_owned(), json!(command));
        }
        (Some(command), false) => {
            let args: Vec<_> = args.iter().map(|arg| quoted(arg)).collect();
            let command = format!("{command} {}", args.join(" "));
            settings.insert("start_command".to_owned(), json!(command));
        }
        (None, false) => notes.push(
            "It had extra arguments for the image's own command, which Podnest cannot add. Write \
             the whole start command in its settings."
                .into(),
        ),
        (None, true) => {}
    }

    let limits = limits(row, 16, notes);
    if let Some(memory) = limits.0 {
        settings.insert("memory_mb".to_owned(), json!(memory));
    }
    if let Some(cpu) = limits.1 {
        settings.insert("cpu_milli".to_owned(), json!(cpu));
    }

    let has_ports = !row.rows("ports").is_empty();
    add_copies(row.number("replicas"), has_ports, &mut settings, notes);
    if has_ports {
        notes.push("Ports it opened on the server itself are not brought over.".into());
    }
    if !row.rows("redirects").is_empty() {
        notes.push("Its redirects are not brought over.".into());
    }
    if row.yes("isPreviewDeploymentsActive") {
        notes.push("Previews of pull requests are not switched on.".into());
    }
    if row.0.iter().any(|(name, value)| name.ends_with("Swarm") && !value.is_null()) {
        notes
            .push("Its Docker Swarm settings, such as health checks, are not brought over.".into());
    }
    if from_image && (row.text("username").is_some() || row.text("password").is_some()) {
        notes.push("Its image needs a login. Connect the registry before the first deploy.".into());
    }
    What::App { source, settings, dockerfile: None, auto_deploy: auto_deploy(row) }
}

fn auto_deploy(row: &Row) -> bool {
    row.0.get("autoDeploy") != Some(&Value::Bool(false))
}

/// The code or image, for an app or for a stack whose file is in Git.
fn source(row: &Row, notes: &mut Vec<String>) -> Option<SourceSpec> {
    let git = |address: String, branch: &str, folder: &str| SourceSpec {
        repo: Some(address),
        branch: row.owned(branch),
        root_dir: folder_in_repo(row.text(folder)),
        watch_paths: row.texts("watchPaths"),
        ..SourceSpec::of(SourceKind::Git)
    };
    let missing = |notes: &mut Vec<String>, why: &str| {
        notes.push(format!("{why} Choose its source before the first deploy."));
        None
    };
    let mut source = match row.text("sourceType").unwrap_or_default() {
        "github" => {
            let (Some(owner), Some(name)) = (row.owned("owner"), row.owned("repository")) else {
                return missing(notes, "It had no repository.");
            };
            let git = git(format!("{owner}/{name}"), "branch", "buildPath");
            SourceSpec { kind: SourceKind::Github, ..git }
        }
        "gitlab" => {
            let path = row.owned("gitlabPathNamespace").or_else(|| {
                Some(format!("{}/{}", row.owned("gitlabOwner")?, row.owned("gitlabRepository")?))
            });
            let Some(path) = path else { return missing(notes, "It had no repository.") };
            notes.push(
                "The file does not name the GitLab server, so gitlab.com is used. Change the \
                 address if it was your own."
                    .into(),
            );
            git(format!("https://gitlab.com/{path}.git"), "gitlabBranch", "gitlabBuildPath")
        }
        "bitbucket" => {
            let name = row.owned("bitbucketRepositorySlug");
            let name = name.or_else(|| row.owned("bitbucketRepository"));
            let (Some(owner), Some(name)) = (row.owned("bitbucketOwner"), name) else {
                return missing(notes, "It had no repository.");
            };
            let address = format!("https://bitbucket.org/{owner}/{name}.git");
            git(address, "bitbucketBranch", "bitbucketBuildPath")
        }
        "git" => {
            let Some(address) = row.owned("customGitUrl") else {
                return missing(notes, "It had no repository.");
            };
            let (address, had_login) = without_login(&address);
            if had_login {
                notes.push(
                    "Its Git address held a password or token, which is taken out. Connect the \
                     repository before the first deploy."
                        .into(),
                );
            }
            git(address, "customGitBranch", "customGitBuildPath")
        }
        "gitea" => {
            return missing(notes, "The file does not say on which Gitea server its code is.");
        }
        "azure-devops" => {
            return missing(notes, "Podnest cannot tell the address of its code in Azure DevOps.");
        }
        "docker" => {
            let Some(image) = row.owned("dockerImage") else {
                return missing(notes, "It had no image.");
            };
            return Some(SourceSpec { repo: Some(image), ..SourceSpec::of(SourceKind::Image) });
        }
        "drop" => {
            notes.push("Its code was uploaded and is not in the file. Upload it again.".into());
            return Some(SourceSpec {
                root_dir: folder_in_repo(row.text("dropBuildPath")),
                ..SourceSpec::of(SourceKind::Upload)
            });
        }
        _ => return missing(notes, "Podnest does not know where its code came from."),
    };
    if row.text("triggerType") == Some("tag") {
        let tags = row.texts("triggerTags");
        source.tag_pattern = Some(tags.first().cloned().unwrap_or_else(|| "*".into()));
        if tags.len() > 1 {
            notes.push(
                "Several tag patterns deployed it. Only the first one is brought over.".into(),
            );
        }
    }
    Some(source)
}

/// `https://name:token@host/…` without the login, and whether there was one. Everything after `?`
/// goes too, because some servers take a token there. An SSH address keeps its user name, which is
/// needed and no secret.
pub(in crate::routes::imports) fn without_login(address: &str) -> (String, bool) {
    let (scheme, rest) = address.split_once("://").unwrap_or(("", address));
    let start = &rest[..rest.find('/').unwrap_or(rest.len())];
    // Such as `git@example.com:shop.git`, where the path may have an `@` as well.
    let usual = !scheme.starts_with("http") && start.matches('@').count() == 1;
    let at = if usual && start.starts_with("git@") {
        start.find('@')
    } else if start.contains(['@', ':']) {
        // Perhaps the last `@` is in the path. But a name or a password can hold an `@`, `:` or `/`
        // too, and a wrong address does less harm than a password that everyone can read.
        rest.rfind('@')
    } else {
        None
    };
    let (login, host) = at.map_or(("", rest), |at| (&rest[..at], &rest[at + 1..]));
    // Only now, because a password can hold these as well.
    let host = host.split(['?', '#']).next().unwrap_or_default();
    let (user, password) = login.split_once(':').unwrap_or((login, ""));
    let keeps_user = scheme == "ssh" || (scheme.is_empty() && password.is_empty());
    let user = if keeps_user && !user.is_empty() { format!("{user}@") } else { String::new() };
    let scheme = if scheme.is_empty() { String::new() } else { format!("{scheme}://") };
    let clean = format!("{scheme}{user}{host}");
    let changed = clean != address;
    (clean, changed)
}

/// Dokploy writes the whole repo as `/`. Here it is empty. `..` stays, so that Podnest refuses it.
fn folder_in_repo(path: Option<&str>) -> String {
    let parts = path.unwrap_or_default().trim().split('/');
    parts.filter(|part| !part.is_empty() && *part != ".").collect::<Vec<_>>().join("/")
}

/// Empty for what Podnest does by itself.
fn build(row: &Row, source: Option<&mut SourceSpec>, notes: &mut Vec<String>) -> Option<Value> {
    let kind = row.text("buildType").unwrap_or("nixpacks");
    let publish = row.text("publishDirectory");
    if publish.is_some() && kind != "static" {
        notes.push(
            "Only the finished files of its build were served there. Podnest runs the app itself, \
             so check its build settings."
                .into(),
        );
    }
    match kind {
        "dockerfile" => {
            let written = folder_in_repo(Some(row.text("dockerfile").unwrap_or("Dockerfile")));
            // There the build sees the folder of the Dockerfile, here the root folder of the app.
            let root = source.as_ref().map_or("", |source| &source.root_dir);
            let file = folder_in_repo(Some(&format!("{root}/{written}")));
            let context = match row.text("dockerContextPath") {
                Some(path) => folder_in_repo(Some(path)),
                None => {
                    file.rsplit_once('/').map(|(folder, _)| folder.to_owned()).unwrap_or_default()
                }
            };
            let inside = match context.as_str() {
                "" => Some(file.as_str()),
                context => file.strip_prefix(context).and_then(|rest| rest.strip_prefix('/')),
            };
            let path = match (inside, source) {
                (Some(path), Some(source)) => {
                    source.root_dir = context;
                    path.to_owned()
                }
                (None, _) => {
                    notes.push(
                        "Its Dockerfile is outside of the folder that the build sees, which \
                         Podnest cannot do. Check its build settings."
                            .into(),
                    );
                    written
                }
                (_, None) => written,
            };
            let mut build = json!({ "method": "dockerfile", "path": path });
            add_stage(&mut build, row.text("dockerBuildStage"), notes);
            Some(build)
        }
        "static" => {
            if row.yes("isStaticSpa") {
                notes.push(
                    "Unknown addresses showed its first page there. Check that this works here."
                        .into(),
                );
            }
            let folder = Some(folder_in_repo(publish)).filter(|folder| !folder.is_empty());
            let folder = folder.unwrap_or_else(|| ".".to_owned());
            Some(json!({ "method": "static", "dir": folder }))
        }
        "railpack" => Some(json!({ "method": "railpack" })),
        "heroku_buildpacks" => {
            if row.text("herokuVersion").is_some_and(|version| version != "26") {
                notes.push(
                    "It was built with another version of Heroku's builder. Podnest uses version \
                     26."
                    .into(),
                );
            }
            Some(json!({ "method": "heroku" }))
        }
        "paketo_buildpacks" => Some(json!({ "method": "paketo" })),
        "nixpacks" => Some(json!({ "method": "nixpacks" })),
        _ => {
            notes.push(BUILT_BY_RAILPACK.into());
            Some(json!({ "method": "railpack" }))
        }
    }
}

/// Memory in MB and processor in thousandths of a core. Dokploy has bytes and billionths.
fn limits(row: &Row, least_mb: u64, notes: &mut Vec<String>) -> (Option<u64>, Option<u64>) {
    let mut read = |field: &str, unit: u64, least: u64, what: &str| {
        row.text(field).or_else(|| row.0.get(field)?.as_u64().map(|_| ""))?;
        let value = row.number(field).map(|value| value.div_ceil(unit));
        let fine = value.filter(|value| *value >= least);
        // Zero means no limit there.
        if fine.is_none() && value != Some(0) {
            notes.push(format!("Its {what} limit cannot be used here and is left out."));
        }
        fine
    };
    let memory = read("memoryLimit", 1024 * 1024, least_mb, "memory");
    (memory, read("cpuLimit", 1_000_000, 10, "processor"))
}

/// For the shell that runs the start command.
fn quoted(arg: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_=./:,@%+".contains(c);
    if !arg.is_empty() && arg.chars().all(plain) {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

fn database(
    name: String,
    engine: &'static str,
    row: &Row,
    notes: &mut Vec<String>,
) -> FoundService {
    let image = row.owned("dockerImage").unwrap_or_default();
    let engine = if engine == "redis" && is_valkey(&image) { "valkey" } else { engine };
    let official = match engine {
        "mongodb" => "mongo",
        "libsql" => "ghcr.io/tursodatabase/libsql-server",
        "valkey" => VALKEY,
        same => same,
    };
    let short = image.strip_prefix("docker.io/").unwrap_or(&image);
    let short = short.strip_prefix("library/").unwrap_or(short);
    let (version, image) = match short.strip_prefix(official) {
        Some("") => (None, None),
        Some(tag) if tag.starts_with(':') && !tag.contains('@') => (Some(tag[1..].into()), None),
        _ if short.is_empty() => (None, None),
        _ => {
            let tag = short.split('@').next().and_then(|name| name.rsplit_once(':'));
            let tag = tag.map(|(_, tag)| tag.to_owned()).filter(|tag| !tag.contains('/'));
            (tag, Some(image.clone()))
        }
    };
    let version = version_of(engine, image.as_deref(), version);
    let (memory, cpu_milli) = limits(row, 64, notes);
    let default = Limits::default();
    let limits =
        Limits { image, memory_mb: memory.unwrap_or(default.memory_mb), cpu_milli, ..default };
    if row.number("externalPort").is_some() {
        notes.push("It could be reached from the internet there. Here it is private.".into());
    }
    if row.text("command").is_some() || !row.texts("args").is_empty() {
        notes.push("Its own start command is not brought over.".into());
    }
    if row.text("env").is_some() {
        notes.push("Its own env vars are not brought over.".into());
    }
    if row.text("databaseRootPassword").is_some() {
        notes.push("The password of its root user is not brought over.".into());
    }
    if row.yes("replicaSets") {
        notes.push("It was a replica set there. It is a single database here.".into());
    }
    if engine == "mongodb" {
        notes.push(
            "The file does not name the database inside MongoDB, so it is called app here. If \
             your apps use another name, backups will miss it."
                .into(),
        );
    }
    let password = row.text("databasePassword").unwrap_or_default().to_owned();
    let what = What::Database {
        engine: engine.into(),
        version,
        username: match engine {
            // Dokploy has no other user, and its addresses name this one.
            "redis" | "valkey" => Some("default".into()),
            _ => row.owned("databaseUser"),
        },
        database_name: row.owned("databaseName"),
        password: password.into(),
        limits,
    };
    FoundService::new(name, what)
}

fn compose(row: &Row, notes: &mut Vec<String>) -> What {
    if row.text("composeType") == Some("stack") {
        let reason = "It is a stack for Docker Swarm, which Podnest does not use.".into();
        return What::LeftOut { kind: "compose".into(), reason };
    }
    let mut stack = Stack::new("");
    if row.text("command").is_some() {
        notes.push("Its own Docker Compose command is not brought over.".into());
    }
    for domain in row.rows("domains") {
        if domain.0.get("enabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if let (Some(part), Some(port)) = (domain.text("serviceName"), domain.port("port")) {
            stack.web.push(Web::new(part, port));
        }
    }
    let auto_deploy = auto_deploy(row);
    if row.text("sourceType") == Some("raw") {
        let text = row.text("composeFile").unwrap_or_default();
        stack.compose = own_folder(text).into();
        return What::Compose { stack, source: None, auto_deploy };
    }
    let mut about_source = Vec::new();
    let Some(source) = source(row, &mut about_source) else {
        let reason = "The file does not say where its code is. Add it by hand.".into();
        return What::LeftOut { kind: "compose".into(), reason };
    };
    notes.extend(about_source);
    // Its path starts at the top of the repository.
    let source = SourceSpec { root_dir: String::new(), ..source };
    let path = row.text("composePath").unwrap_or("docker-compose.yml");
    stack.path = Some(path.trim_start_matches("./").trim_start_matches('/').to_owned());
    What::Compose { stack, source: Some(source), auto_deploy }
}

/// Dokploy keeps the files of a stack in the folder `files` beside the one with the Compose file.
/// Here it is inside.
fn own_folder(text: &str) -> String {
    static FILES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(^|[^./\w-])\.\./files($|[^\w.-])").expect("the pattern is right")
    });
    FILES.replace_all(text, "$1./files$2").into_owned()
}

/// Moves the files of a stack from its mounts to the place where its Compose file looks for them.
fn stack_files(stack: &mut Stack, row: &Row, mounts: &mut Vec<FoundMount>) {
    mounts.retain(|mount| !matches!(mount.what, MountKind::File { .. }));
    for row in row.rows("mounts") {
        let Some(mut file) = mount(&row) else { continue };
        let MountKind::File { content } = &mut file.what else { continue };
        let path = row.text("filePath").and_then(|path| project_path(path.trim_start_matches('/')));
        match path.filter(|path| !path.is_empty()) {
            Some(path) => {
                stack.files.insert(format!("files/{path}"), std::mem::take(content));
            }
            None => mounts.push(file),
        }
    }
}

/// The file only has their names, not what they do.
fn has_rules(domain: &Row) -> bool {
    !domain.texts("middlewares").is_empty()
}

fn domains(row: &Row, notes: &mut Vec<String>) -> Vec<FoundDomain> {
    let mut found = Vec::new();
    for domain in row.rows("domains") {
        let Some(host) = domain.owned("host") else { continue };
        // Free addresses that hold the IP address of the old server.
        if [".traefik.me", ".sslip.io", ".nip.io"].iter().any(|free| host.ends_with(free)) {
            notes.push(format!("Its automatic address {host} belongs to the old server."));
            continue;
        }
        if domain.0.get("enabled") == Some(&Value::Bool(false)) {
            notes.push(format!("Its address {host} was switched off and is not brought over."));
            continue;
        }
        let inner = domain.text("internalPath").is_some_and(|path| path != "/");
        if has_rules(&domain) {
            notes.push(format!(
                "Its address {host} is not brought over, because it has rules of its own there, and \
                 they may keep strangers out. Set up such rules here first, then add it under \
                 Domains."
            ));
            continue;
        }
        if inner || domain.yes("stripPath") {
            notes.push(format!("Special rules for its address {host} are not brought over."));
        }
        found.push(FoundDomain {
            path: domain.owned("path").unwrap_or_else(|| "/".into()),
            port: domain.port("port"),
            service: domain.owned("serviceName"),
            host,
        });
    }
    found
}

fn mount(row: &Row) -> Option<FoundMount> {
    let path = row.owned("mountPath")?;
    let what = match row.text("type")? {
        "volume" => MountKind::Volume { name: row.owned("volumeName")? },
        "bind" => MountKind::Folder { host_path: row.owned("hostPath")? },
        "file" => {
            let content = row.text("content").unwrap_or_default().to_owned();
            MountKind::File { content: content.into() }
        }
        _ => return None,
    };
    Some(FoundMount { path, what })
}

#[cfg(test)]
mod tests;
