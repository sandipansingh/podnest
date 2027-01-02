//! Compose projects and one-click services. All of an environment become one Compose file, so their
//! services, volumes and names in `.env` get the project's name in front.
//!
//! The file is not copied. It is read as `engine` does, so what runs here is what ran in Podnest.
//! While it is read, each env var has a mark in place of its value, which becomes `${NAME}`.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_core::{OrInternal, Result, Secret};
use podnest_db::{
    entities::{deploys, services},
    kinds::ScopeType,
};

use super::{
    super::{
        compose::{
            After, Content, EnvFile, From, OpenTo, Project, Restart, Service, StackSettings, Web,
        },
        deploys::open_env,
    },
    OWN_IMAGES, Var, Write, Writer, limits, plain, prefix, protection,
    yaml::Yaml,
};

/// Around the number of an env var. Unicode keeps these two for private use.
const MARK: [char; 2] = ['\u{e000}', '\u{e001}'];

/// Env vars that people often write their secrets into. One with a fixed value is asked for too.
const SECRET_NAMES: [&str; 11] = [
    "PASS",
    "PWD",
    "SECRET",
    "TOKEN",
    "CREDENTIAL",
    "PRIVATE",
    "APIKEY",
    "API_KEY",
    "_KEY",
    "SALT",
    "AUTH",
];

/// The live version of one project, read with marks.
struct Stack<'a> {
    service: &'a services::Model,
    settings: StackSettings,
    project: Project,
    /// The files next to it. `None` is one that is not text.
    files: BTreeMap<String, Option<String>>,
    /// Those that were pasted, without values filled in.
    pasted: BTreeMap<String, Secret>,
    /// By the numbers in the marks.
    vars: Vec<(String, Var)>,
}

impl Stack<'_> {
    /// An env file fills in its values itself, so it must not have them already.
    fn env_text(&self, path: &str) -> Option<&str> {
        let pasted = self.pasted.get(path).filter(|_| self.settings.fills_env_files);
        pasted.map(Secret::expose).or_else(|| self.files.get(path)?.as_deref())
    }
}

impl Writer<'_> {
    pub(super) async fn stack(&mut self, service: services::Model) -> Result<()> {
        let Some(live) = self.live(&service).await? else {
            self.skip(&service, "it has no live version yet");
            return Ok(());
        };
        let known = self.vars_of(&service).await?;
        let stack = match self.read(&service, &live, known)? {
            Ok(stack) => stack,
            Err(why) => {
                self.skip(&service, &why);
                return Ok(());
            }
        };
        let _ = writeln!(self.about, "- `{}` is a Compose project", service.slug);
        if StackSettings::read(&service.settings.0)?.stopped {
            self.about.push_str("  - It is stopped in Podnest. Here it starts with the others\n");
        }
        self.about_code(&service, &live).await?;
        self.about_domains(&service).await?;
        let folders = stack.project.server_folders();
        if !folders.is_empty() {
            let _ = writeln!(
                self.about,
                "  - It uses these folders of the server. Copy them, or change them in the file: \
                 `{}`",
                folders.join("`, `")
            );
        }
        for volume in &stack.project.volumes {
            self.volumes.push((stack.named(volume), Yaml::Map(Vec::new())));
        }
        self.networks.push((stack.network(), Yaml::Map(Vec::new())));
        for (name, one) in &stack.project.services {
            let entries = self.part(&stack, name, one);
            self.services.push((stack.named(name), Yaml::Map(entries)));
        }
        Ok(())
    }

    /// The inner error is for the README: why it cannot be exported.
    fn read<'s>(
        &self,
        service: &'s services::Model,
        live: &deploys::Model,
        mut known: BTreeMap<String, Var>,
    ) -> Result<Result<Stack<'s>, String>> {
        let settings = StackSettings::read(&live.settings.0)?;
        let content = settings.open(self.cx, &service.id)?;
        // A file `.env` next to it has values too. The person's own win.
        let own: BTreeMap<String, Secret> =
            open_env(self.cx, live)?.into_iter().map(|(name, var)| (name, var.value)).collect();
        let mut values = BTreeMap::new();
        if let Some(text) = content.raw.get(".env") {
            let bytes = BASE64_STANDARD.decode(text.expose()).internal()?;
            values = settings.read_env_file(&String::from_utf8_lossy(&bytes), &own)?;
        }
        values.extend(own);
        let vars: Vec<(String, Var)> = values
            .into_iter()
            .map(|(name, value)| {
                // One that is gone since then counts as secret, as new ones do.
                let var = known.remove(&name).unwrap_or_else(|| Var {
                    id: format!("{} of {}", name, service.id),
                    scope: ScopeType::Service,
                    secret: true,
                    value: value.clone(),
                });
                (name, var.at_that_time(value))
            })
            .collect();

        let works = |marked: &BTreeSet<usize>| read(&content, &vars, marked);
        let is_asked = |var: &Var| var.secret || self.known.is_in(var.value.expose());
        // An empty value stays empty, because `${A:-b}` asks whether there is one.
        let mut marked: BTreeSet<usize> = (0..vars.len())
            .filter(|n| is_asked(&vars[*n].1) && !vars[*n].1.value.expose().is_empty())
            .collect();
        if works(&marked).is_none() {
            // Some stand where a mark cannot, such as the number of a port.
            let odd: Vec<_> =
                marked.iter().copied().filter(|n| works(&BTreeSet::from([*n])).is_none()).collect();
            for n in odd {
                let (name, var) = &vars[n];
                if !is_a_number(var.value.expose()) {
                    return Ok(Err(format!(
                        "its file uses the env var {name} for something that must be known before \
                         it starts. If the value is no secret, say so in Podnest and export again"
                    )));
                }
                marked.remove(&n);
            }
        }
        let Some((project, files)) = works(&marked) else {
            return Ok(Err("its file can only be read with its secret values".to_owned()));
        };
        Ok(Ok(Stack { service, settings, project, files, pasted: content.files, vars }))
    }

    /// One service of the file.
    fn part(&mut self, stack: &Stack, name: &str, service: &Service) -> Vec<(String, Yaml)> {
        let mut out = Entries(Vec::new());
        let is_built = service.build.is_some() || stack.project.built_by(name).is_some();
        let own = stack.settings.images.get(name).filter(|_| is_built);
        if let Some(image) = own {
            out.text("image", plain(image));
            self.own_image(&mut out.0, image, &stack.named(name));
        } else {
            let image = service.image.as_deref().unwrap_or_default();
            let image = self.fill(stack, &format!("{name}_IMAGE"), image);
            // Nobody may offer one of Podnest's own names on Docker Hub.
            if image.starts_with(OWN_IMAGES) {
                out.plain("pull_policy", "never");
            }
            out.text("image", image);
        }
        for (key, words) in [("entrypoint", &service.entrypoint), ("command", &service.command)] {
            if let Some(words) = words {
                let upper = key.to_ascii_uppercase();
                let words = words
                    .iter()
                    .enumerate()
                    .map(|(n, word)| self.fill(stack, &format!("{name}_{upper}_{}", n + 1), word));
                out.texts(key, words.collect());
            }
        }
        let env = self.stack_env(stack, name, service);
        out.map("environment", env);

        self.mounts(stack, name, service, &mut out);
        out.map_of(
            "sysctls",
            service.sysctls.iter().map(|(key, value)| (key, self.fill(stack, key, value))),
        );
        let tmpfs = service.tmpfs.iter().map(|(path, options)| {
            let end = if options.is_empty() { String::new() } else { format!(":{options}") };
            self.fill(stack, &format!("{name}_TMPFS"), &format!("{path}{end}"))
        });
        out.texts("tmpfs", tmpfs.collect());
        self.ports(stack, name, service, &mut out);

        let after = service.after.iter().map(|(other, after)| {
            let condition = match after {
                After::Started => "service_started",
                After::Healthy => "service_healthy",
                After::Done => "service_completed_successfully",
            };
            let condition = Yaml::Plain(condition.to_owned());
            (stack.named(other), Yaml::Map(vec![("condition".to_owned(), condition)]))
        });
        out.map("depends_on", after.collect());
        if let Some(health) = &service.health {
            let mut about = Entries(Vec::new());
            let test = health
                .test
                .iter()
                .map(|word| self.fill(stack, &format!("{name}_HEALTHCHECK"), word));
            about.texts("test", test.collect());
            about.plain("interval", format!("{}ms", health.interval_ms));
            about.plain("timeout", format!("{}ms", health.timeout_ms));
            about.plain("start_period", format!("{}ms", health.start_ms));
            about.plain("retries", health.retries.to_string());
            out.map("healthcheck", about.0);
        }
        out.map("networks", self.names_in_networks(stack, name, service));
        for (key, value) in [
            ("hostname", &service.hostname),
            ("user", &service.user),
            ("working_dir", &service.working_dir),
            ("stop_signal", &service.stop_signal),
        ] {
            if let Some(value) = value {
                let upper = key.to_ascii_uppercase();
                out.text(key, self.fill(stack, &format!("{name}_{upper}"), value));
            }
        }
        let hosts =
            service.hosts.iter().map(|host| self.fill(stack, &format!("{name}_EXTRA_HOSTS"), host));
        out.texts("extra_hosts", hosts.collect());
        if let Some(bytes) = service.shm_bytes {
            out.text("shm_size", format!("{bytes}b"));
        }
        if let Some(seconds) = service.stop_seconds {
            out.plain("stop_grace_period", format!("{seconds}s"));
        }
        let ulimits = service.ulimits.iter().map(|(name, soft, hard)| {
            let both = [("soft", soft), ("hard", hard)];
            let both = both.map(|(key, limit)| (key.to_owned(), Yaml::Plain(limit.to_string())));
            (name.clone(), Yaml::Map(both.into()))
        });
        out.map("ulimits", ulimits.collect());
        for (key, on) in
            [("init", service.init), ("tty", service.tty), ("stdin_open", service.stdin)]
        {
            if on {
                out.plain(key, "true");
            }
        }
        out.texts("cap_add", service.add_rights.clone());
        out.0.extend(limits(
            service.memory_mb.unwrap_or(stack.settings.memory_mb),
            service.cpu_milli,
        ));
        out.0.extend(protection(&service.drop_rights));
        match service.restart {
            Restart::Always => out.plain("restart", "unless-stopped"),
            Restart::OnFailure => out.plain("restart", "on-failure"),
            Restart::Never => out.text("restart", "no"),
        }
        out.0
    }

    /// The same env vars as in Podnest: those of `env_file`, then its own.
    fn stack_env(&mut self, stack: &Stack, name: &str, service: &Service) -> Vec<(String, Yaml)> {
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        for EnvFile { path, .. } in &service.env_files {
            if path == ".env" {
                let all = stack.vars.iter().enumerate();
                env.extend(all.map(|(n, (name, var))| (name.clone(), self.mark(n, var))));
            } else if let Some(text) = stack.env_text(path) {
                let marks = stack.vars.iter().enumerate();
                let marks = marks.map(|(n, (name, var))| (name.clone(), self.mark(n, var).into()));
                // It was read before the version went live.
                let all = stack.settings.read_env_file(text, &marks.collect()).unwrap_or_default();
                let all = all.into_iter();
                env.extend(all.map(|(name, value)| (name, value.expose().to_owned())));
            }
        }
        let own = service.env.iter();
        env.extend(own.map(|(name, value)| (name.clone(), value.expose().to_owned())));
        env.into_iter()
            .map(|(key, text)| {
                let id = format!("{name}_{key}");
                let value = if may_be_secret(&key, &text) {
                    self.ask_whole(stack, &id, &text, "It may be a secret")
                } else {
                    self.fill(stack, &id, &text)
                };
                (key, Yaml::text(value))
            })
            .collect()
    }

    fn mark(&self, n: usize, var: &Var) -> String {
        let value = var.value.expose();
        let asked = var.secret || self.known.is_in(value);
        if asked && !value.is_empty() { marked(n) } else { value.to_owned() }
    }

    /// A text of the file for the exported one, where marks refer to `.env`.
    fn fill(&mut self, stack: &Stack, id: &str, text: &str) -> String {
        if self.known.is_in(&without_marks(text)) {
            return self.ask_whole(stack, id, text, "It has a secret in it");
        }
        parts(text, stack.vars.len())
            .into_iter()
            .map(|part| match part {
                Part::Text(text) => plain(text),
                Part::Var(n) => {
                    let (name, var) = &stack.vars[n];
                    self.ask_var(stack.service, name, var)
                }
            })
            .collect()
    }

    /// Asks for a whole text, which has no env var of its own in Podnest.
    fn ask_whole(&mut self, stack: &Stack, id: &str, text: &str, why: &str) -> String {
        let slug = &stack.service.slug;
        let name: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
            .collect();
        let about = format!("{name} of {slug}. {why}. Copy it from its Compose file");
        let value = Secret::from(stack.real(text));
        let wanted = format!("{}_{name}", prefix(slug));
        // The same text of one service can be asked for once, and another text needs its own name.
        self.asked(&format!("{} {id} {text}", stack.service.id), &wanted, &about, &value)
    }

    fn mounts(&mut self, stack: &Stack, name: &str, service: &Service, out: &mut Entries) {
        let mut mounts = Vec::new();
        let mut configs = Vec::new();
        for mount in &service.mounts {
            let end = if mount.read_only { ":ro" } else { "" };
            let target = self.fill(stack, &format!("{name}_VOLUMES"), &mount.target);
            let path = match &mount.from {
                From::Volume(volume) => {
                    mounts.push(format!("{}:{target}{end}", stack.named(volume)));
                    continue;
                }
                From::Server(path) => {
                    mounts.push(format!("{}:{target}{end}", plain(path)));
                    continue;
                }
                From::Project(path) => path,
            };
            let below = |file: &str| {
                let rest = if path.is_empty() { Some(file) } else { file.strip_prefix(&**path) };
                rest.filter(|rest| path.is_empty() || rest.is_empty() || rest.starts_with('/'))
                    .map(|rest| rest.trim_start_matches('/').to_owned())
            };
            let found: Vec<_> = stack
                .files
                .iter()
                .filter_map(|(file, text)| Some((file, below(file)?, text)))
                .collect();
            // What a person has to add, so that no secret is in the export without being asked for.
            // A file has no place to ask for only a part of it.
            let is_left_out = |file: &str, text: &Option<String>| {
                let is_secret = |text: &String| self.known.is_in(&without_marks(text));
                is_env_file(file) && !self.including.secrets || text.as_ref().is_none_or(is_secret)
            };
            // Only the Compose file can take a value from `.env`, or make a file a program.
            let is_config = |text: &str| text.contains(MARK[0]) || text.starts_with("#!");
            let found: Vec<_> = found
                .into_iter()
                .map(|(file, rest, text)| {
                    (file, rest, text.as_ref().filter(|_| !is_left_out(file, text)))
                })
                .collect();
            let whole = !found.iter().any(|(_, _, text)| text.is_some_and(|text| is_config(text)));
            if whole {
                let folder = format!("./{}/{path}", stack.service.slug);
                mounts.push(format!("{}:{target}{end}", plain(folder.trim_end_matches('/'))));
            }
            for (file, rest, text) in found {
                let target = if rest.is_empty() {
                    target.clone()
                } else {
                    format!("{}/{}", target.trim_end_matches('/'), plain(&rest))
                };
                let own = format!("{}/{file}", stack.service.slug);
                if !whole && text.is_none_or(|text| !is_config(text)) {
                    mounts.push(format!("./{}:{target}{end}", plain(&own)));
                }
                let Some(text) = text else {
                    let _ = writeln!(
                        self.about,
                        "  - Put its file `{file}` at `{own}` yourself. It is not text, or it has \
                         secrets in it"
                    );
                    continue;
                };
                if !is_config(text) {
                    self.files.insert(own, text.clone());
                    continue;
                }
                let config = self.config_name(own);
                let content = Yaml::text(self.fill(stack, file, text));
                let content = Yaml::Map(vec![("content".to_owned(), content)]);
                self.configs.insert(config.clone(), content);
                let mode = if text.starts_with("#!") { "0755" } else { "0644" };
                configs.push(Yaml::Map(vec![
                    ("source".to_owned(), Yaml::text(config)),
                    ("target".to_owned(), Yaml::text(target)),
                    ("mode".to_owned(), Yaml::Plain(mode.to_owned())),
                ]));
            }
        }
        out.texts("volumes", mounts);
        let has_configs = !configs.is_empty();
        if has_configs {
            out.0.push(("configs".to_owned(), Yaml::List(configs)));
        }
        if service.read_only && has_configs {
            let _ = writeln!(
                self.about,
                "  - `{name}` may write to its own disk here, because Docker Compose cannot put \
                 files into it otherwise"
            );
        } else if service.read_only {
            out.plain("read_only", "true");
        }
    }

    /// A name for a file in the Compose file, which has fewer letters to choose from.
    fn config_name(&mut self, path: String) -> String {
        if let Some(name) = self.config_names.get(&path) {
            return name.clone();
        }
        let wanted = path.replace(|c: char| !c.is_ascii_alphanumeric(), "-");
        let mut name = wanted.clone();
        let mut number = 2;
        while self.config_names.values().any(|other| *other == name) {
            name = format!("{wanted}-{number}");
            number += 1;
        }
        self.config_names.insert(path, name.clone());
        name
    }

    fn ports(&mut self, stack: &Stack, name: &str, service: &Service, out: &mut Entries) {
        let mut ports = Vec::new();
        let mut seen = BTreeSet::new();
        for Web { port, host, .. } in stack.settings.web.iter().filter(|web| web.service == name) {
            if !seen.insert(*port) {
                continue;
            }
            let outside = self.next_port();
            ports.push(format!("127.0.0.1:{outside}:{port}"));
            let was =
                host.as_ref().map(|host| format!(", for {}", self.shown(host))).unwrap_or_default();
            let _ = writeln!(self.about, "  - `{name}` answers on http://127.0.0.1:{outside}{was}");
        }
        for port in service.ports.iter().filter(|_| stack.settings.open_ports) {
            let Some(server) = port.opens() else { continue };
            if port.udp && !stack.settings.opens_all_ports {
                continue;
            }
            let end = if port.udp { "/udp" } else { "" };
            let (address, whom) = match port.open_to {
                OpenTo::Everyone => ("", "to everyone who can reach this computer"),
                OpenTo::Server => ("127.0.0.1:", "only to this computer"),
                // Perhaps an env var that is not written out. Closed is safe.
                OpenTo::Other => {
                    let _ = writeln!(
                        self.about,
                        "  - `{name}` does not open port {server}{end} here, because its address in \
                         the file is not known. Add it to `ports` if you need it"
                    );
                    continue;
                }
            };
            ports.push(format!("{address}{server}:{}{end}", port.container));
            let _ =
                writeln!(self.about, "  - `{name}` opens port {server}{end} {whom}, as in Podnest");
        }
        out.texts("ports", ports);
    }

    /// Others in the environment know it as `shop--db`, and only its own project as `db`.
    fn names_in_networks(
        &self,
        stack: &Stack,
        name: &str,
        service: &Service,
    ) -> Vec<(String, Yaml)> {
        let mut inside: BTreeSet<&str> = BTreeSet::from([name]);
        inside.extend(service.names.iter().map(String::as_str));
        for other in stack.project.services.values() {
            let links = other.links.iter().filter(|(to, _)| to == name);
            inside.extend(links.map(|(_, name)| name.as_str()));
        }
        let mut own = vec![("aliases".to_owned(), Yaml::texts(inside))];
        // Is there also an app called `db`? Then its own project's must win.
        let taken = |name: &String| self.slugs.contains(name);
        let services = &stack.project.services;
        if services.keys().any(taken) || services.values().any(|one| one.names.iter().any(taken)) {
            own.push(("gw_priority".to_owned(), Yaml::Plain("1".to_owned())));
        }
        let first = stack.settings.web.first().is_some_and(|web| web.service == name);
        let slug = first.then(|| ("aliases".to_owned(), Yaml::texts([stack.service.slug.clone()])));
        vec![
            ("default".to_owned(), Yaml::Map(slug.into_iter().collect())),
            (stack.network(), Yaml::Map(own)),
        ]
    }
}

impl Stack<'_> {
    /// No slug has two dashes, so this cannot be the name of an app.
    fn named(&self, name: &str) -> String {
        format!("{}--{name}", self.service.slug)
    }

    /// The network of only this project. It cannot be `default`, which is the one of all.
    fn network(&self) -> String {
        format!("{}--network", self.service.slug)
    }

    /// The text with the values in it. Never print it.
    fn real(&self, text: &str) -> String {
        let parts = parts(text, self.vars.len()).into_iter();
        parts
            .map(|part| match part {
                Part::Text(text) => text,
                Part::Var(n) => self.vars[n].1.value.expose(),
            })
            .collect()
    }
}

type Files = BTreeMap<String, Option<String>>;

/// Reads the project with marks for these env vars, and the files it uses.
fn read(
    content: &Content,
    vars: &[(String, Var)],
    marks: &BTreeSet<usize>,
) -> Option<(Project, Files)> {
    let env: BTreeMap<&str, String> = vars
        .iter()
        .enumerate()
        .map(|(n, (name, var))| {
            let value = var.value.expose();
            (&**name, if marks.contains(&n) { marked(n) } else { value.to_owned() })
        })
        .collect();
    let get = |name: &str| env.get(name).cloned();
    let project = Project::read(content.compose.expose(), &get).ok()?;
    let mut files = Files::new();
    for (path, text) in &content.raw {
        let bytes = BASE64_STANDARD.decode(text.expose()).ok()?;
        files.insert(path.clone(), String::from_utf8(bytes).ok());
    }
    for (path, text) in &content.files {
        files.insert(path.clone(), Some(fill_known(text.expose(), &get)));
    }
    for (path, text) in &project.files {
        files.insert(path.clone(), Some(text.expose().to_owned()));
    }
    // What is looked up by its name must have its real one.
    let looked_up = |service: &Service| {
        let paths = service.mounts.iter().map(|mount| match &mount.from {
            From::Project(path) | From::Server(path) | From::Volume(path) => path.clone(),
        });
        let env_files = service.env_files.iter().map(|file| file.path.clone());
        let links = service.links.iter().map(|(_, name)| name.clone());
        let vars = service.env.keys().chain(service.sysctls.keys()).cloned();
        paths
            .chain(vars)
            .chain(env_files)
            .chain(links)
            .chain(service.names.clone())
            .collect::<Vec<_>>()
    };
    let odd = project.services.values().flat_map(looked_up).any(|name| name.contains(MARK[0]));
    (!odd).then_some((project, files))
}

/// Fills in `${NAME}` in a file where the name has a value, as `engine` does.
fn fill_known(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        out.push_str(before);
        let value = after.split_once('}').and_then(|(name, rest)| Some((env(name)?, rest)));
        rest = if let Some((value, rest)) = value {
            out.push_str(&value);
            rest
        } else {
            out.push_str("${");
            after
        };
    }
    out + rest
}

fn marked(n: usize) -> String {
    format!("{}{n}{}", MARK[0], MARK[1])
}

enum Part<'a> {
    Text(&'a str),
    Var(usize),
}

/// Splits a text at its marks. `count` is the number of env vars, because a stranger's file could
/// have such signs of its own.
fn parts(text: &str, count: usize) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    for (n, piece) in text.split(MARK[0]).enumerate() {
        let mark = piece.split_once(MARK[1]).filter(|_| n > 0);
        let var = mark.and_then(|(n, rest)| Some((n.parse().ok().filter(|n| *n < count)?, rest)));
        match var {
            Some((var, rest)) => parts.extend([Part::Var(var), Part::Text(rest)]),
            None => parts.push(Part::Text(piece)),
        }
    }
    parts
}

fn without_marks(text: &str) -> String {
    let parts = parts(text, usize::MAX).into_iter();
    // Not joined, or two harmless halves could look like a secret.
    let texts = parts.filter_map(|part| match part {
        Part::Text(text) => Some(text),
        Part::Var(_) => None,
    });
    texts.collect::<Vec<_>>().join(" \n ")
}

/// Such as a port, an amount of memory or `true`, which hold no secret where the file uses them.
fn is_a_number(value: &str) -> bool {
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = value.len() - number.len();
    let is_number = !number.is_empty() && number.chars().all(|c| c.is_ascii_digit() || c == '.');
    let word = value.to_ascii_lowercase();
    value.len() <= 12 && unit <= 3 && is_number
        || ["true", "false", "yes", "no", "on", "off"].contains(&word.as_str())
}

/// Whether a person may have typed a password into this value of the file. What comes from an env
/// var does not count, because that is asked for anyway.
fn may_be_secret(name: &str, text: &str) -> bool {
    let typed = without_marks(text);
    let typed = typed.trim();
    if !typed.contains(char::is_alphanumeric) || is_a_number(typed) {
        return false;
    }
    let name = name.to_ascii_uppercase();
    let is_path = typed.starts_with('/') || name.ends_with("_FILE");
    !is_path && is_secret_name(&name) || has_password(text)
}

fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    SECRET_NAMES.iter().any(|word| name.contains(word))
}

/// Whether an address such as `postgres://app:typed@db`, or a list such as `Server=db;Pwd=typed`,
/// has a password that does not come from an env var.
fn has_password(text: &str) -> bool {
    let is_typed = |text: &str| without_marks(text).contains(|c: char| !c.is_whitespace());
    let in_address = text.split("://").skip(1).any(|rest| {
        let user = rest.rsplit_once('@').map(|(user, _)| user);
        user.and_then(|user| user.split_once(':')).is_some_and(|(_, password)| is_typed(password))
    });
    let in_list = text.split([';', '&', '?', ',', ' ']).any(|part| {
        part.split_once('=').is_some_and(|(name, value)| is_secret_name(name) && is_typed(value))
    });
    in_address || in_list
}

/// Such as `.env`, `.env.local` or `web.env`.
fn is_env_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    name.starts_with(".env") || name.ends_with(".env")
}

/// The settings of a service, without empty ones.
struct Entries(Vec<(String, Yaml)>);

impl Entries {
    fn plain(&mut self, key: &str, value: impl Into<String>) {
        self.0.push((key.to_owned(), Yaml::Plain(value.into())));
    }

    fn text(&mut self, key: &str, value: impl Into<String>) {
        self.0.push((key.to_owned(), Yaml::text(value)));
    }

    fn texts(&mut self, key: &str, values: Vec<String>) {
        if !values.is_empty() || key == "entrypoint" || key == "command" {
            self.0.push((key.to_owned(), Yaml::texts(values)));
        }
    }

    fn map(&mut self, key: &str, values: Vec<(String, Yaml)>) {
        if !values.is_empty() {
            self.0.push((key.to_owned(), Yaml::Map(values)));
        }
    }

    fn map_of<'a>(&mut self, key: &str, values: impl Iterator<Item = (&'a String, String)>) {
        self.map(key, values.map(|(key, value)| (key.clone(), Yaml::text(value))).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_looks_like_a_password_is_asked_for() {
        for (name, value) in [
            ("DB_PASSWORD", "hunter2"),
            ("jwt_secret", "abc"),
            ("API_KEY", "x-1"),
            ("DATABASE_URL", "postgres://app:hunter2@db/app"),
            ("DATABASE_URL", "postgres://\u{e000}1\u{e001}:hunter2@\u{e000}2\u{e001}:5432/app"),
            ("DATABASE_URL", "postgres://a:\u{e000}1\u{e001}x@db/app"),
            ("DB_PASSWORD", "typed-\u{e000}1\u{e001}"),
            ("DATABASE", "Server=db;Password=hunter2;User=app"),
        ] {
            assert!(may_be_secret(name, value), "{name}");
        }
        for (name, value) in [
            ("PASSWORD", ""),
            ("ALLOW_EMPTY_PASSWORD", "yes"),
            ("TOKEN_TTL", "3600"),
            ("DB_PASSWORD_FILE", "/run/secrets/db"),
            ("DATABASE_URL", "postgres://db/app"),
            ("SECRET", "\u{e000}1\u{e001}"),
            ("TITLE", "My shop"),
            ("DATABASE_URL", "postgres://app:\u{e000}1\u{e001}@db:5432/app"),
            ("DATABASE", "Server=db;Password=\u{e000}1\u{e001};User=app"),
        ] {
            assert!(!may_be_secret(name, value), "{name}");
        }
    }

    #[test]
    fn marks_are_found_again_and_others_stay() {
        let text = format!("a{}b{}\u{e000}x\u{e001}", marked(1), marked(7));
        let found: Vec<_> = parts(&text, 2)
            .into_iter()
            .map(|part| match part {
                Part::Text(text) => text.to_owned(),
                Part::Var(n) => format!("<{n}>"),
            })
            .collect();
        assert_eq!(found.concat(), "a<1>b7\u{e001}x\u{e001}");
    }
}
