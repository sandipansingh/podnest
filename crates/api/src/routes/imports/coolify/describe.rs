//! Turns what was read from Coolify into what Podnest creates, with a note for everything that is
//! different here or cannot come over. A note never holds a value of an env var, a password or a
//! command, because commands can hold one too.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_actions::areas::{
    compose::{Project, Stack, Web, project_path},
    crons::CronSpec,
    databases::{Limits, version_of},
    imports::{
        Found, FoundDomain, FoundEnvironment, FoundMount, FoundProject, FoundService, FoundVar,
        MountKind, What, asks_for_login, list_volumes,
    },
    services::{PASTED_FILE, SourceSpec},
};
use podnest_core::Secret;
use podnest_db::kinds::SourceKind;
use serde_json::{Value, json};
use url::Url;

use super::{
    client::{Install, Row},
    env,
};
use crate::routes::imports::{
    BUILT_BY_RAILPACK, VALKEY, add_copies, add_stage, dokploy::without_login, is_valkey,
};

/// One long text could otherwise be copied into hundreds of services or domains.
const LONGEST_ADDRESS: usize = 2_000;
const LONGEST_NAME: usize = 200;
const LONGEST_JSON: usize = 256 * 1024;
const MOST_ADDRESSES: usize = 100;
const MOST_PATHS: usize = 1_000;

fn by_environment(rows: &[Row]) -> HashMap<i64, Vec<&Row>> {
    let mut found: HashMap<_, Vec<_>> = HashMap::new();
    for row in rows {
        if let Some(id) = row.number("environment_id") {
            found.entry(id).or_default().push(row);
        }
    }
    found
}

pub fn describe(install: &Install) -> Found {
    let mut projects = Vec::new();
    let mut empty = 0;
    let [apps, databases, stacks] = [&install.applications, &install.databases, &install.services]
        .map(|all| by_environment(all));
    // Each one counts once, or a wrong answer could multiply everything in it.
    let mut seen = HashSet::new();
    for row in &install.projects {
        let mut shared = false;
        let mut environments = Vec::new();
        for environment in row.rows("environments").unwrap_or_default() {
            let Some(id) = environment.number("id").filter(|id| seen.insert(*id)) else { continue };
            let name = environment.owned("name").unwrap_or_default();
            let mut found = FoundEnvironment {
                production: name.eq_ignore_ascii_case("production"),
                name,
                ..Default::default()
            };
            let here = apps.get(&id).into_iter().flatten();
            found.services.extend(here.map(|row| app(row, &install.git, &mut shared)));
            let here = databases.get(&id).into_iter().flatten();
            found.services.extend(here.map(|row| database(row)));
            let here = stacks.get(&id).into_iter().flatten();
            found.services.extend(here.map(|row| stack(row, &mut shared)));
            environments.push(found);
        }
        if environments.iter().all(|environment| environment.services.is_empty()) {
            empty += 1;
            continue;
        }
        let mut project = FoundProject {
            name: row.owned("name").unwrap_or_default(),
            environments,
            ..Default::default()
        };
        if shared {
            project.notes.push(
                "Shared variables are filled in where a service refers to them. They are not \
                 created as shared env vars."
                    .into(),
            );
        }
        projects.push(project);
    }
    let mut notes = vec![
        "What is in databases and volumes is not brought over. Databases start empty.".to_owned(),
        "Scheduled backups, tags, notifications and earlier deploys are not brought over.".into(),
        "Access to private code and images is not brought over. Connect it here, and choose it in \
         each app that needs it."
            .into(),
        "Without a memory limit there, an app gets 512 MB here, and a database 1024 MB.".into(),
        "Nothing is deployed yet, and nothing changes in Coolify. Delete the API token there when \
         you are done."
            .into(),
    ];
    if empty > 0 {
        notes.push(format!("Projects without a service are left out: {empty}."));
    }
    if install.servers > 1 {
        notes.push(format!(
            "Coolify has {} servers. Everything of this import goes to one server here.",
            install.servers
        ));
    }
    Found { from: "Coolify".into(), from_podnest: false, projects, notes }
}

fn name(row: &Row) -> String {
    row.owned("name").or_else(|| row.owned("uuid")).unwrap_or_default()
}

/// The parts that apps and stacks share.
fn finish(
    mut found: FoundService,
    row: &Row,
    notes: Vec<String>,
    shared: &mut bool,
) -> FoundService {
    let with_nixpacks = matches!(&found.what, What::App { settings, .. }
        if settings.get("build").is_some_and(|build| build["method"] == "nixpacks"));
    let mut env = env::read(&row.rows("envs").unwrap_or_default(), with_nixpacks);
    *shared |= env.shared;
    found.notes = notes;
    found.notes.extend(env.notes);
    // The commands of the build come first. With Railpack an env var of the same name counts more,
    // and Coolify gives Nixpacks its own commands in a way that beats them.
    env.vars.retain(|var| {
        !var.name.starts_with("NIXPACKS_") || !found.env.iter().any(|own| own.name == var.name)
    });
    found.env.retain(|own| !env.vars.iter().any(|var| var.name == own.name));
    found.env.extend(env.vars);
    match row.rows("tasks") {
        Some(all) => tasks(row, &all, &mut found),
        None => found.notes.push(
            "This version of Coolify does not tell whether it has scheduled tasks. Check it there."
                .into(),
        ),
    }
    found
}

/// Coolify's words for a schedule.
const SCHEDULES: [(&str, &str); 6] = [
    ("every_minute", "* * * * *"),
    ("hourly", "0 * * * *"),
    ("daily", "0 0 * * *"),
    ("weekly", "0 0 * * 0"),
    ("monthly", "0 0 1 * *"),
    ("yearly", "0 0 1 1 *"),
];
/// In seconds, for a task that does not say.
const TASK_LIMIT: i64 = 300;
const DAY_MINUTES: i64 = 24 * 60;

/// Its scheduled tasks, or why one cannot come over. Podnest checks their times later.
fn tasks(row: &Row, all: &[Row], found: &mut FoundService) {
    let parts = matches!(found.what, What::Compose { .. }).then(|| parts(row));
    let zone = row.text("server_timezone");
    let mut off = Vec::new();
    for task in all {
        let name = name(task);
        let mut left_out =
            |why: &str| found.notes.push(format!("Its scheduled task {name} is left out. {why}"));
        let Some(command) = task.text("command") else {
            left_out("Coolify does not show its command.");
            continue;
        };
        if task.flag("use_shell") == Some(false) {
            left_out("It ran without a shell, and a scheduled job here needs one.");
            continue;
        }
        let part = match &parts {
            None => None,
            Some(parts) => match part(parts, task.text("container"), row.text("uuid")) {
                Some(part) => Some(part),
                None => {
                    left_out("Coolify does not say which part of the project runs it.");
                    continue;
                }
            },
        };
        let times = task.text("frequency").unwrap_or_default();
        let plain = times.strip_prefix('@').unwrap_or(times);
        let known = SCHEDULES.iter().find(|(word, _)| *word == plain);
        let times = known.map_or(times, |(_, schedule)| schedule);
        let mut cron = CronSpec::new(&name, times, command);
        cron.time_zone = zone.unwrap_or("UTC").to_owned();
        cron.part = part;
        let limit = task.number("timeout").unwrap_or(TASK_LIMIT).clamp(1, DAY_MINUTES * 60);
        cron.limit_minutes = (limit + 59) / 60;
        if task.flag("enabled") == Some(false) {
            off.push(name);
        }
        found.crons.push(cron);
    }
    if !off.is_empty() {
        found.notes.push(format!("Was switched off in Coolify too: {}.", off.join(", ")));
    }
    if zone.is_none() && !found.crons.is_empty() {
        found.notes.push(
            "Coolify does not tell the time zone of its scheduled tasks. Here it is UTC, so check \
             their times."
                .into(),
        );
    }
}

/// The names of the containers of a stack, as in its Compose file.
fn parts(row: &Row) -> Vec<String> {
    let lists = ["applications", "databases"].map(|list| row.rows(list).unwrap_or_default());
    let names: Vec<_> = lists.iter().flatten().filter_map(|part| part.owned("name")).collect();
    if !names.is_empty() {
        return names;
    }
    // Apps have them only in the file. Missing values do not matter for the names.
    let text = without_own_keys(row.text("docker_compose_raw").unwrap_or_default());
    let file = Project::read(&text, &|_| Some("1".to_owned()));
    file.map(|file| file.services.into_keys().collect()).unwrap_or_default()
}

/// The part that Coolify runs a task in. It ignores the name if there is only one, and the name can
/// also be that of a container, such as `web-<uuid>` or `web-<uuid>-120000`.
fn part(parts: &[String], container: Option<&str>, uuid: Option<&str>) -> Option<String> {
    if let [only] = parts {
        return Some(only.clone());
    }
    let container = container?;
    let end = uuid.and_then(|uuid| container.find(&format!("-{uuid}")));
    let name = &container[..end.unwrap_or(container.len())];
    // A file that cannot be read has none, and then the name is all there is.
    (parts.is_empty() || parts.iter().any(|part| part == name)).then(|| name.to_owned())
}

fn app(row: &Row, git: &[Row], shared: &mut bool) -> FoundService {
    let settings = row.row("settings");
    let kind = row.text("build_pack").unwrap_or("nixpacks");
    let mut notes = Vec::new();
    let mut env = Vec::new();
    let mut domains = domains(row.text("fqdn"), None, &mut notes);
    let source = source(row, git, kind, &mut notes);
    let auto_deploy = settings.flag("is_auto_deploy_enabled") != Some(false);
    let what = if kind == "dockercompose" {
        domains.extend(compose_domains(row, &mut notes));
        let own = ["docker_compose_custom_start_command", "docker_compose_custom_build_command"];
        if own.iter().any(|field| row.text(field).is_some()) {
            notes.push("Its own Docker Compose commands are not brought over.".into());
        }
        let each = compose_addresses(row);
        let parts = each.iter().map(|(name, address)| (name.as_str(), address.as_deref()));
        let mut stack = stack_of(row, parts, source.is_some(), &mut notes);
        if source.is_some() {
            let path = row.text("docker_compose_location").unwrap_or("/docker-compose.yaml");
            stack.path = Some(path.trim_start_matches('/').to_owned());
        }
        What::Compose { stack, source, auto_deploy }
    } else {
        let settings = app_settings(row, &settings, kind, &mut env, &mut notes);
        let dockerfile = written_dockerfile(row, kind).map(Secret::from);
        What::App { source, settings, dockerfile, auto_deploy }
    };
    cut_paths(&settings, &domains, &mut notes);
    around(row, &settings, &mut notes);

    let mut found = FoundService::new(name(row), what);
    // Its container has a new name after every deploy, so others use one of these.
    let alias = row.text("custom_network_aliases").and_then(|all| all.split(',').next());
    found.old_address = alias
        .or_else(|| settings.text("custom_internal_name"))
        .or_else(|| row.text("uuid"))
        .map(|address| address.trim().to_owned());
    // Coolify keeps them as Base64.
    let labels = row.text("custom_labels").unwrap_or_default();
    let labels = BASE64_STANDARD
        .decode(labels)
        .map_or_else(|_| labels.into(), |plain| String::from_utf8_lossy(&plain).into_owned());
    found.protected = row.yes("is_http_basic_auth_enabled") || asks_for_login(&labels);
    match &mut found.what {
        What::Compose { stack, source, .. } => {
            let (files, mounts) = stack_files(row, source.is_none(), &mut notes);
            (stack.files, found.mounts) = (files, mounts);
        }
        _ => found.mounts = mounts(row, &mut notes),
    }
    found.domains = domains;
    found.env = env;
    finish(found, row, notes, shared)
}

fn app_settings(
    row: &Row,
    settings: &Row,
    kind: &str,
    env: &mut Vec<FoundVar>,
    notes: &mut Vec<String>,
) -> BTreeMap<String, Value> {
    let mut found = BTreeMap::new();
    let only_files = kind == "static" || settings.yes("is_static");
    let publish = folder_in_repo(row.text("publish_directory"));
    match kind {
        "dockerimage" => {}
        "dockerfile" => {
            let path = match written_dockerfile(row, kind) {
                Some(_) => PASTED_FILE.to_owned(),
                None => {
                    folder_in_repo(Some(row.text("dockerfile_location").unwrap_or("Dockerfile")))
                }
            };
            let mut build = json!({ "method": "dockerfile", "path": path });
            add_stage(&mut build, row.text("dockerfile_target_build"), notes);
            found.insert("build".to_owned(), build);
        }
        "static" => {
            let folder = if publish.is_empty() { "." } else { &publish };
            found.insert("build".to_owned(), json!({ "method": "static", "dir": folder }));
        }
        _ => {
            let method = if kind == "nixpacks" { "nixpacks" } else { "railpack" };
            if !matches!(kind, "nixpacks" | "railpack") {
                notes.push(BUILT_BY_RAILPACK.into());
            }
            found.insert("build".to_owned(), json!({ "method": method }));
            for (field, end) in [("install_command", "INSTALL_CMD"), ("build_command", "BUILD_CMD")]
            {
                if let Some(command) = row.owned(field) {
                    let name = format!("{}_{end}", method.to_uppercase());
                    env.push(FoundVar::new(&name, command.into()));
                    let what = field.replace('_', " ");
                    notes.push(format!("Its own {what} is in the env var {name}."));
                }
            }
            if let Some(command) = row.text("start_command").filter(|_| !only_files) {
                found.insert("start_command".to_owned(), json!(command));
            }
            if only_files {
                notes.push(
                    "Only the finished files of its build were served there. Podnest runs the app \
                     itself, so check its build settings."
                        .into(),
                );
            }
        }
    }
    if only_files && settings.yes("is_spa") {
        let note = "Unknown addresses showed its first page there. Check that this works here.";
        notes.push(note.into());
    }
    if only_files && row.text("custom_nginx_configuration").is_some() {
        notes.push("Its own Nginx settings are not brought over.".into());
    }

    if !only_files {
        let ports = row.text("ports_exposes").unwrap_or_default().split(',');
        let mut ports: Vec<u16> = ports.filter_map(|port| port.trim().parse().ok()).collect();
        ports.retain(|port| *port > 0);
        if let Some(port) = ports.first() {
            found.insert("port".to_owned(), json!(port));
        }
        if ports.iter().any(|port| *port != ports[0]) {
            let first = ports[0];
            notes.push(format!("It opened several ports. Here visitors reach only port {first}."));
        }
    }
    if let Some(command) = row.text("post_deployment_command").filter(|_| !only_files) {
        found.insert("after_live_command".to_owned(), json!(command));
    }
    if row.yes("health_check_enabled") {
        if row.text("health_check_type") == Some("cmd") {
            notes.push("The command that checked its health is not brought over.".into());
        } else if let Some(path) = row.text("health_check_path").filter(|path| *path != "/") {
            found.insert(
                "health_path".to_owned(),
                json!(format!("/{}", path.trim_start_matches('/'))),
            );
        }
    }
    let (memory, cpu) = limits(row, 16, notes);
    if let Some(memory) = memory {
        found.insert("memory_mb".to_owned(), json!(memory));
    }
    if let Some(cpu) = cpu {
        found.insert("cpu_milli".to_owned(), json!(cpu));
    }
    let has_ports = row.text("ports_mappings").is_some();
    let there = row.number("swarm_replicas").and_then(|there| there.try_into().ok());
    add_copies(there, has_ports, &mut found, notes);
    found
}

/// What an app had around it that has no place here.
fn around(row: &Row, settings: &Row, notes: &mut Vec<String>) {
    let there = |field: &str| row.text(field).is_some();
    let all = [
        (there("ports_mappings"), "Ports it opened on the server itself are not brought over."),
        (there("custom_docker_run_options"), "Its own Docker options are not brought over."),
        (
            there("pre_deployment_command"),
            "The command that ran before its deploys is not brought over. It ran in the old version. \
             Podnest's Command before going live runs in the new one.",
        ),
        (
            matches!(row.text("redirect"), Some("www" | "non-www")),
            "Its redirect between the addresses with and without www is not brought over.",
        ),
        (
            settings.yes("is_preview_deployments_enabled"),
            "Previews of pull requests are not switched on.",
        ),
        (settings.yes("is_gpu_enabled"), "Its access to a graphics card is not brought over."),
        (
            settings.yes("is_git_submodules_enabled")
                && there("git_repository")
                && !there("dockerfile")
                && row.text("build_pack") != Some("dockerimage"),
            "Coolify also fetched the Git submodules of its code, if it has any. Check that it \
             builds here.",
        ),
    ];
    notes.extend(all.into_iter().filter(|(yes, _)| *yes).map(|(_, note)| note.to_owned()));
}

/// The text of a Dockerfile that a person wrote in Coolify itself. It is then the source, and what
/// the row says about a repository does not count.
fn written_dockerfile<'a>(row: &'a Row, kind: &str) -> Option<&'a str> {
    row.text("dockerfile").filter(|_| kind == "dockerfile")
}

fn source(row: &Row, git: &[Row], kind: &str, notes: &mut Vec<String>) -> Option<SourceSpec> {
    if kind == "dockerimage" {
        let Some(image) = row.owned("docker_registry_image_name") else {
            notes.push("It had no image. Choose its source before the first deploy.".into());
            return None;
        };
        let image = match row.text("docker_registry_image_tag") {
            None => image,
            Some(tag) => match tag.strip_prefix("sha256-").or(tag.strip_prefix("sha256:")) {
                Some(hash) => format!("{image}@sha256:{hash}"),
                None => format!("{image}:{tag}"),
            },
        };
        return Some(SourceSpec { repo: Some(image), ..SourceSpec::of(SourceKind::Image) });
    }
    if written_dockerfile(row, kind).is_some() {
        return None;
    }
    let Some(repo) = row.owned("git_repository") else {
        notes.push("It had no repository. Choose its source before the first deploy.".into());
        return None;
    };

    let short = |path: &str| {
        let part = |part: &str| {
            !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        path.split_once('/').is_some_and(|(owner, name)| part(owner) && part(name))
    };
    let source_type = row.text("source_type").and_then(|name| name.rsplit('\\').next());
    let host = git
        .iter()
        .find(|one| one.text("kind") == source_type && one.number("id") == row.number("source_id"));
    // Without a scheme it is only the path on the Git server that it is connected to.
    let path_only = !repo.contains("://") && !repo.contains('@');
    let (repo, mut had_login) = without_login(&repo);
    let (source_kind, address) = if path_only {
        let path = repo.trim_matches('/').trim_end_matches(".git").to_owned();
        let web = host.and_then(|host| host.text("html_url"));
        let web = web.filter(|web| web.len() <= LONGEST_ADDRESS);
        let web = match web {
            Some(web) => {
                let (web, login) = without_login(web);
                had_login |= login;
                web.trim_end_matches('/').to_owned()
            }
            None if source_type == Some("GitlabApp") => "https://gitlab.com".to_owned(),
            None if source_type == Some("GiteaApp") => {
                notes.push(
                    "Coolify does not say on which Gitea server its code is. Choose its source \
                     before the first deploy."
                        .into(),
                );
                return None;
            }
            None => "https://github.com".to_owned(),
        };
        if web == "https://github.com" && short(&path) {
            (SourceKind::Github, path)
        } else {
            (SourceKind::Git, format!("{web}/{path}.git"))
        }
    } else {
        let github = repo.strip_prefix("https://github.com/");
        let github = github.map(|path| path.trim_end_matches('/').trim_end_matches(".git"));
        match github.filter(|path| short(path)) {
            Some(path) => (SourceKind::Github, path.to_owned()),
            None => (SourceKind::Git, repo),
        }
    };
    let connected = host
        .is_some_and(|host| host.flag("is_public") == Some(false) && host.number("id") != Some(0));
    if had_login {
        notes.push(
            "Its Git address held a password or token, which is taken out. Connect the repository \
             before the first deploy."
                .into(),
        );
    } else if connected
        || row.number("private_key_id").is_some_and(|id| id > 0)
        || row.text("git_https_username").is_some()
    {
        notes.push(
            "Coolify had its own access to this code. If the code is private, connect it before \
             the first deploy."
                .into(),
        );
    }
    if row.text("git_commit_sha").is_some_and(|commit| commit != "HEAD") {
        notes.push("It stayed at one commit there. Here the newest one is deployed.".into());
    }
    let watch = row.text("watch_paths").unwrap_or_default().lines().map(str::trim);
    Some(SourceSpec {
        repo: Some(address),
        branch: row.owned("git_branch"),
        root_dir: folder_in_repo(row.text("base_directory")),
        watch_paths: watch
            .filter(|path| !path.is_empty())
            .take(MOST_PATHS)
            .map(str::to_owned)
            .collect(),
        ..SourceSpec::of(source_kind)
    })
}

/// Coolify writes the whole repo as `/`. Here it is empty. `..` stays, so that Podnest refuses it.
fn folder_in_repo(path: Option<&str>) -> String {
    let parts = path.unwrap_or_default().split('/');
    parts.filter(|part| !part.is_empty() && *part != ".").collect::<Vec<_>>().join("/")
}

/// Memory in MB and processor in thousandths of a core. Coolify has texts such as `512m` and `1.5`.
fn limits(row: &Row, least_mb: u64, notes: &mut Vec<String>) -> (Option<u64>, Option<u64>) {
    let mut read = |field: &str, what: &str, least: u64, read: fn(&str) -> Option<f64>| {
        let text = match row.get(field)? {
            Value::Number(number) => number.to_string(),
            other => other.as_str()?.trim().to_lowercase(),
        };
        if text.is_empty() {
            return None;
        }
        let value = read(&text).filter(|value| (0.0..1e12).contains(value));
        // Zero means no limit there.
        if value == Some(0.0) {
            return None;
        }
        let value = value.map(|value| value.ceil() as u64).filter(|value| *value >= least);
        if value.is_none() {
            notes.push(format!("Its {what} limit cannot be used here and is left out."));
        }
        value
    };
    let memory = read("limits_memory", "memory", least_mb, |text| {
        let end = text.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(text.len());
        let (number, unit) = text.split_at(end);
        let in_mb = match unit.trim_end_matches('b') {
            "" => 1.0 / 1024.0 / 1024.0,
            "k" => 1.0 / 1024.0,
            "m" => 1.0,
            "g" => 1024.0,
            _ => return None,
        };
        Some(number.trim().parse::<f64>().ok()? * in_mb)
    });
    let cpu = read("limits_cpus", "processor", 10, |text| Some(text.parse::<f64>().ok()? * 1000.0));
    (memory, cpu)
}

/// Addresses such as `https://a.example.com:3000/api,https://b.example.com`. The port is the one
/// inside the container.
fn domains(text: Option<&str>, service: Option<&str>, notes: &mut Vec<String>) -> Vec<FoundDomain> {
    let mut found = Vec::new();
    let service = service.filter(|name| name.len() <= LONGEST_NAME);
    let mut all = text.unwrap_or_default().split(',');
    for address in all.by_ref().take(MOST_ADDRESSES) {
        let Ok(url) = Url::parse(address.trim()) else { continue };
        let Some(host) = url.host_str() else { continue };
        // Free addresses that hold the IP address of the old server.
        if [".sslip.io", ".nip.io", ".traefik.me"].iter().any(|free| host.ends_with(free)) {
            notes.push(format!("Its automatic address {host} belongs to the old server."));
            continue;
        }
        found.push(FoundDomain {
            host: host.to_owned(),
            path: url.path().to_owned(),
            port: url.port(),
            service: service.map(str::to_owned),
        });
    }
    if all.next().is_some() {
        notes.push(format!("Only its first {MOST_ADDRESSES} addresses are looked at."));
    }
    found
}

/// Coolify takes the path of an address away before the app sees a request, unless that is switched
/// off. Here the app gets the whole path. `row` is what holds the switch.
fn cut_paths(row: &Row, domains: &[FoundDomain], notes: &mut Vec<String>) {
    if row.flag("is_stripprefix_enabled") == Some(false) {
        return;
    }
    for FoundDomain { host, path, .. } in domains.iter().filter(|domain| domain.path != "/") {
        notes.push(format!(
            "Coolify cut off the path of {host}{path} before the app saw it. Here the app gets the \
             whole path, so check that it answers there."
        ));
    }
}

/// The parts of a stack with their addresses, from one text of JSON such as
/// `{"web": {"domain": "https://a.example.com"}}`.
fn compose_addresses(row: &Row) -> Vec<(String, Option<String>)> {
    let text = row.text("docker_compose_domains").unwrap_or_default();
    if text.len() > LONGEST_JSON {
        return Vec::new();
    }
    let all: Value = serde_json::from_str(text).unwrap_or_default();
    let all = all.as_object().into_iter().flatten().take(MOST_ADDRESSES);
    all.map(|(service, entry)| {
        let address = entry.as_str().or_else(|| entry["domain"].as_str());
        (service.clone(), address.map(str::to_owned))
    })
    .collect()
}

fn compose_domains(row: &Row, notes: &mut Vec<String>) -> Vec<FoundDomain> {
    if row.text("docker_compose_domains").is_some_and(|text| text.len() > LONGEST_JSON) {
        notes.push("It has too many addresses. They are not brought over.".into());
    }
    let all = compose_addresses(row);
    all.iter()
        .flat_map(|(service, address)| domains(address.as_deref(), Some(service), notes))
        .collect()
}

/// A Compose file, and which of its parts visitors can open.
fn stack_of<'a>(
    row: &Row,
    parts: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    in_git: bool,
    notes: &mut Vec<String>,
) -> Stack {
    let text = row.text("docker_compose_raw").unwrap_or_default();
    let words = words(text);
    let mut stack = Stack::new("");
    stack.web = pages(parts, &words);
    let own = list_volumes(&without_own_keys(text));
    if !in_git {
        stack.compose = own.into();
    } else if own.trim_end() != text {
        notes.push(
            "Its Compose file only works in Coolify as it is. Before the first deploy, take out \
             exclude_from_hc and is_directory, and add each volume to the list of volumes at the \
             end."
                .into(),
        );
    }
    let env = row.rows("envs").unwrap_or_default();
    let env = env.iter().filter(|var| !var.yes("is_preview")).filter_map(|var| var.text("key"));
    let env: BTreeSet<_> = env.collect();
    let mut addresses = Vec::new();
    let mut missing = Vec::new();
    for name in env.into_iter().map(env::short) {
        if ADDRESS_VARS.iter().any(|start| name.starts_with(start)) {
            addresses.push(name);
        } else if !name.starts_with("SERVICE_") && !words.contains(name) {
            missing.push(name);
        }
    }
    if !addresses.is_empty() {
        notes.push(format!(
            "These env vars hold its address on the old server. Change them once it has its new \
             address: {}.",
            addresses.join(", ")
        ));
    }
    // Coolify adds an `env_file` with all of them to every part.
    if !missing.is_empty() && !text.is_empty() && !words.contains("env_file") {
        notes.push(format!(
            "In Coolify every part of it got all env vars. Here a part gets those that its Compose \
             file gives it. These are not in the file: {}. Add \"env_file: .env\" to a part that \
             needs them.",
            missing.join(", ")
        ));
    }
    stack
}

const ADDRESS_VARS: [&str; 2] = ["SERVICE_URL_", "SERVICE_FQDN_"];

fn words(text: &str) -> HashSet<&str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').collect()
}

/// The port is a part of the address, or of a name in the file such as `SERVICE_URL_WEB_3000`.
fn pages<'a>(
    parts: impl Iterator<Item = (&'a str, Option<&'a str>)>,
    words: &HashSet<&str>,
) -> Vec<Web> {
    // Coolify writes the name of `my-app` as `MYAPP` or `MY_APP`.
    let plain = |name: &str| {
        let letters = name.chars().filter(char::is_ascii_alphanumeric);
        letters.map(|c| c.to_ascii_uppercase()).collect::<String>()
    };
    let mut ports: BTreeMap<String, u16> = BTreeMap::new();
    for word in words {
        let name = ADDRESS_VARS.iter().find_map(|start| word.strip_prefix(start));
        let Some((name, port)) = name.and_then(|name| name.rsplit_once('_')) else { continue };
        if let Ok(port) = port.parse::<u16>() {
            // A set has no order, and the answer must be the same each time.
            ports.entry(plain(name)).and_modify(|old| *old = port.min(*old)).or_insert(port);
        }
    }
    let mut pages = Vec::new();
    for (part, addresses) in parts.filter(|(part, _)| part.len() <= LONGEST_NAME) {
        let known = ports.get(&plain(part)).copied();
        for address in addresses.unwrap_or_default().split(',').take(MOST_ADDRESSES) {
            let Ok(url) = Url::parse(address.trim()) else { continue };
            pages.extend(url.port().or(known).map(|port| Web::new(part, port)));
        }
    }
    pages
}

/// Coolify adds keys of its own to Compose files. Podnest refuses a key that it does not know.
fn without_own_keys(text: &str) -> String {
    let own = |line: &&str| {
        let line = line.trim();
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        ["exclude_from_hc", "is_directory", "isDirectory"].contains(&key)
            && ["true", "false"].contains(&value.trim())
    };
    text.split_inclusive('\n').filter(|line| !own(line)).collect()
}

/// The files next to a Compose file, and those that cannot come over. Its volumes are in the file.
fn stack_files(
    row: &Row,
    inline: bool,
    notes: &mut Vec<String>,
) -> (BTreeMap<String, Secret>, Vec<FoundMount>) {
    let mut files = BTreeMap::new();
    let folder = format!("/{}/", row.text("uuid").unwrap_or_default());
    let mut left = mounts(row, notes);
    left.retain(|mount| matches!(mount.what, MountKind::File { .. }));
    if !inline {
        return (files, left);
    }
    left.clear();
    for file in row.row("storages").rows("file_storages").unwrap_or_default() {
        if file.yes("is_directory") {
            continue;
        }
        let Some(target) = file.owned("mount_path") else { continue };
        // Such as `/data/coolify/services/<uuid>/config/app.conf`.
        let path = file.text("fs_path").and_then(|path| {
            let inside = path.split_once(&folder).map(|(_, inside)| inside);
            project_path(inside.or_else(|| path.strip_prefix("./"))?)
        });
        let content = file.get("content").and_then(Value::as_str);
        match (path.filter(|path| !path.is_empty()), content) {
            (Some(path), Some(content)) => {
                files.insert(path, content.to_owned().into());
            }
            (Some(path), None) => notes.push(format!(
                "Coolify does not tell what is in the file {path}. Add it here by hand."
            )),
            (None, content) => {
                let content = content.unwrap_or_default().to_owned().into();
                left.push(FoundMount { path: target, what: MountKind::File { content } });
            }
        }
    }
    (files, left)
}

fn mounts(row: &Row, notes: &mut Vec<String>) -> Vec<FoundMount> {
    let storages = row.row("storages");
    let (Some(volumes), Some(files)) =
        (storages.rows("persistent_storages"), storages.rows("file_storages"))
    else {
        notes.push(
            "This version of Coolify does not tell which storage it has. Check it there.".into(),
        );
        return Vec::new();
    };
    let mut found = Vec::new();
    for volume in volumes {
        let Some(path) = volume.owned("mount_path") else { continue };
        let what = match volume.owned("host_path") {
            Some(host_path) => MountKind::Folder { host_path },
            None => MountKind::Volume { name: name(&volume) },
        };
        found.push(FoundMount { path, what });
    }
    for file in files {
        let Some(path) = file.owned("mount_path") else { continue };
        let content = file.get("content").and_then(Value::as_str);
        let what = match (content, file.owned("fs_path")) {
            (Some(content), _) if !file.yes("is_directory") => {
                MountKind::File { content: content.to_owned().into() }
            }
            (_, Some(host_path)) => MountKind::Folder { host_path },
            _ => continue,
        };
        found.push(FoundMount { path, what });
    }
    found
}

/// Coolify's name for a kind of database, ours, the image, and the fields with its login.
struct Kind {
    theirs: &'static str,
    engine: &'static str,
    image: &'static str,
    username: &'static str,
    database: &'static str,
    password: &'static str,
}

const fn kind(
    [theirs, engine, image]: [&'static str; 3],
    [username, database, password]: [&'static str; 3],
) -> Kind {
    Kind { theirs, engine, image, username, database, password }
}

const KINDS: [Kind; 8] = [
    kind(
        ["standalone-postgresql", "postgres", "postgres"],
        ["postgres_user", "postgres_db", "postgres_password"],
    ),
    kind(
        ["standalone-mysql", "mysql", "mysql"],
        ["mysql_user", "mysql_database", "mysql_password"],
    ),
    kind(
        ["standalone-mariadb", "mariadb", "mariadb"],
        ["mariadb_user", "mariadb_database", "mariadb_password"],
    ),
    kind(
        ["standalone-mongodb", "mongodb", "mongo"],
        ["mongo_initdb_root_username", "mongo_initdb_database", "mongo_initdb_root_password"],
    ),
    kind(["standalone-redis", "redis", "redis"], ["", "", "redis_password"]),
    kind(["standalone-keydb", "keydb", "eqalpha/keydb"], ["", "", "keydb_password"]),
    kind(
        ["standalone-dragonfly", "dragonfly", "docker.dragonflydb.io/dragonflydb/dragonfly"],
        ["", "", "dragonfly_password"],
    ),
    kind(
        ["standalone-clickhouse", "clickhouse", "clickhouse/clickhouse-server"],
        ["clickhouse_admin_user", "clickhouse_db", "clickhouse_admin_password"],
    ),
];

fn database(row: &Row) -> FoundService {
    let left_out = |reason: &str| {
        let what = What::LeftOut { kind: "database".into(), reason: reason.into() };
        FoundService::new(name(row), what)
    };
    let theirs = row.text("database_type").or(row.text("type")).unwrap_or_default();
    let Some(kind) = KINDS.iter().find(|kind| kind.theirs == theirs) else {
        return left_out(if theirs == "standalone-sqlite" {
            "Podnest cannot run SQLite as a database of its own yet."
        } else {
            "Podnest does not know this kind of database."
        });
    };
    let envs = row.rows("envs").unwrap_or_default();
    // Newer versions keep the login of Redis only as env vars.
    let from_env = |wanted: &str| {
        let var = envs.iter().find(|var| var.text("key") == Some(wanted));
        var.filter(|_| kind.engine == "redis").and_then(|var| {
            // A shared one is filled in only here.
            let value = var.owned("value")?;
            if value.contains("{{") { var.owned("real_value") } else { Some(value) }
        })
    };
    let password = row.owned(kind.password).or_else(|| from_env("REDIS_PASSWORD"));
    let Some(password) = password.filter(|password| !password.contains("{{")) else {
        return left_out(
            "Coolify does not show its password, because it is locked. Create this database by \
             hand.",
        );
    };

    let mut notes = Vec::new();
    let mut username = row.owned(kind.username).or_else(|| from_env("REDIS_USERNAME"));
    if username.as_deref().is_some_and(|name| name.eq_ignore_ascii_case("root")) {
        username = None;
        notes.push(
            "Its user was called root, which is not possible here. The new one is called app, so \
             change the env vars that name it."
                .into(),
        );
    }
    if matches!(kind.engine, "redis" | "keydb" | "dragonfly") {
        // The one in every address that Coolify shows for it.
        username.get_or_insert_with(|| "default".into());
    }
    let image = row.text("image").unwrap_or_default();
    let (engine, official) = match kind.engine {
        "redis" if is_valkey(image) => ("valkey", VALKEY),
        same => (same, kind.image),
    };
    let (version, image) = version(image, official);
    let version = version_of(engine, image.as_deref(), version);
    let (memory, cpu_milli) = limits(row, 64, &mut notes);
    let memory_mb = memory.unwrap_or(Limits::default().memory_mb);
    let there = |field: &str| row.text(field).is_some();
    let own_settings = row.0.iter().any(|(name, value)| {
        let filled = value.as_str().is_some_and(|text| !text.trim().is_empty());
        filled && (name.ends_with("_conf") || name == "postgres_initdb_args")
    });
    let all = [
        (row.yes("is_public"), "It could be reached from the internet there. Here it is private."),
        (there("ports_mappings"), "Ports it opened on the server itself are not brought over."),
        (own_settings, "Its own settings file is not brought over."),
        (
            row.rows("init_scripts").is_some_and(|scripts| !scripts.is_empty()),
            "The scripts that ran at its first start are not brought over.",
        ),
        (there("custom_docker_run_options"), "Its own Docker options are not brought over."),
        (
            there("mysql_root_password") || there("mariadb_root_password"),
            "The password of its root user is not brought over.",
        ),
        (row.yes("enable_ssl"), "Encrypted connections are not switched on."),
        (
            row.rows("backup_configs").is_some_and(|backups| !backups.is_empty()),
            "Its scheduled backups are not brought over. Set up new ones.",
        ),
        (
            envs.iter().any(|var| {
                !matches!(var.text("key"), Some("REDIS_PASSWORD" | "REDIS_USERNAME") | None)
            }),
            "Its own env vars are not brought over.",
        ),
    ];
    notes.extend(all.into_iter().filter(|(yes, _)| *yes).map(|(_, note)| note.to_owned()));
    let mut found = FoundService::new(
        name(row),
        What::Database {
            engine: engine.into(),
            version,
            username,
            database_name: row.owned(kind.database),
            password: password.into(),
            limits: Limits { image, memory_mb, cpu_milli, ..Default::default() },
        },
    );
    found.old_address = row.owned("uuid");
    found.notes = notes;
    found
}

/// The version of an official image, or the whole image if it is another one.
fn version(image: &str, official: &str) -> (Option<String>, Option<String>) {
    let short = image.strip_prefix("docker.io/").unwrap_or(image);
    let short = short.strip_prefix("library/").unwrap_or(short);
    match short.strip_prefix(official) {
        _ if short.is_empty() => (None, None),
        Some("") => (None, None),
        Some(tag) if tag.starts_with(':') && !tag.contains('@') => (Some(tag[1..].into()), None),
        _ => {
            let tag = short.split('@').next().and_then(|name| name.rsplit_once(':'));
            let tag = tag.map(|(_, tag)| tag.to_owned()).filter(|tag| !tag.contains('/'));
            (tag, Some(image.to_owned()))
        }
    }
}

/// What Coolify calls a service: a Compose file, mostly from its list of one-click services.
fn stack(row: &Row, shared: &mut bool) -> FoundService {
    let mut notes = Vec::new();
    if row.text("service_type").is_some() {
        notes.push(
            "It was a one-click service there. Here it is a normal Compose project, so it does \
             not update from Podnest's list of templates."
                .into(),
        );
    }
    let parts = row.rows("applications").unwrap_or_default();
    let each = parts.iter().filter_map(|part| Some((part.text("name")?, part.text("fqdn"))));
    let mut stack = stack_of(row, each, false, &mut notes);
    let (files, mounts) = stack_files(row, true, &mut notes);
    stack.files = files;
    let what = What::Compose { stack, source: None, auto_deploy: true };
    let mut found = FoundService::new(name(row), what);
    for part in &parts {
        let addresses = domains(part.text("fqdn"), part.text("name"), &mut notes);
        cut_paths(part, &addresses, &mut notes);
        found.domains.extend(addresses);
    }
    // Its containers are called `<part>-<uuid>`.
    found.old_address = row.owned("uuid");
    found.mounts = mounts;
    finish(found, row, notes, shared)
}

#[cfg(test)]
mod tests;
