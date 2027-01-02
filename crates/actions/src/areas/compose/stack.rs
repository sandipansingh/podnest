//! What is saved about a Compose project.

use std::collections::{BTreeMap, BTreeSet};

use podnest_core::{Error, OrInternal, Result, Secret, secret::for_sealing, slug};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{
    env_file::{read_env_file, read_old_env_file},
    file::{From as Source, PROFILES, Project, project_path, server_folder, shown_path},
    fill::needed,
};
use crate::{
    Cx,
    areas::{
        domains::{check_path, read_name},
        services::{BaseImage, BuildPlace},
    },
};

const MOST_FILES: usize = 200;
const MOST_FILE_BYTES: usize = 4 * 1024 * 1024;

/// A page of a project that visitors can open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Web {
    /// The service in the Compose file
    pub service: String,
    /// The port it listens on
    pub port: u16,
    /// It speaks only HTTPS there. Its certificate is not checked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub https: bool,
    /// Which of the project's own domains leads here. The domain itself is added like any other.
    /// Without one, the page has an address below the apps domain
    #[serde(default)]
    pub host: Option<String>,
    /// The page that must answer before a new version counts as working
    #[serde(default = "start_page")]
    pub path: String,
    /// Only for one-click services: it also answers at the address of another page, but only
    /// `path` and everything below it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub shares: Option<Shares>,
}

/// The page whose address another page shares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shares {
    pub service: String,
    pub port: u16,
    /// Whether the service gets `/users` for a visitor's `/api/users`.
    #[serde(default)]
    pub strip: bool,
}

impl Shares {
    pub fn with(&self, web: &Web) -> bool {
        self.service == web.service && self.port == web.port
    }
}

fn start_page() -> String {
    "/".to_owned()
}

impl Web {
    pub fn new(service: impl Into<String>, port: u16) -> Self {
        Self {
            service: service.into(),
            port,
            https: false,
            host: None,
            path: start_page(),
            shares: None,
        }
    }
}

/// The address of each page below the apps domain, if it can have one. They are worked out together,
/// because a service with two pages needs the port in one of them.
pub fn page_addresses(own_slug: &str, apps_domain: &str, webs: &[Web]) -> Vec<Option<String>> {
    // A slug never holds two dashes, so this cannot be the address of another service.
    let plain = |web: &Web| format!("{own_slug}--{}", slug(&web.service, |_| false));
    let id = |web: &Web| (web.service.clone(), web.port);
    let mut names = vec![None; webs.len()];
    let mut taken = BTreeMap::new();
    if let (Some(first), Some(web)) = (names.first_mut(), webs.first()) {
        *first = Some(own_slug.to_owned());
        taken.insert(own_slug.to_owned(), id(web));
    }
    // First whoever can have the plain name, so that a later clash takes no address away.
    for (name, web) in names.iter_mut().zip(webs).skip(1) {
        if *taken.entry(plain(web)).or_insert_with(|| id(web)) == id(web) {
            *name = Some(plain(web));
        }
    }
    for (name, web) in names.iter_mut().zip(webs).filter(|(name, _)| name.is_none()) {
        let mut wanted = plain(web);
        // A name that is too long is left out below, so this ends.
        while wanted.len() <= 63 && taken.get(&wanted).is_some_and(|there| *there != id(web)) {
            wanted = format!("{wanted}-{}", web.port);
        }
        taken.insert(wanted.clone(), id(web));
        *name = Some(wanted);
    }
    // `ab--…` is kept for names in other alphabets, and certificates for it are refused.
    let fits = |(number, name): (usize, Option<String>)| {
        name.filter(|name| number == 0 || (own_slug.len() != 2 && name.len() <= 63))
            .map(|name| format!("{name}.{apps_domain}"))
    };
    names.into_iter().enumerate().map(fits).collect()
}

/// Pages as a person wrote them. Their domains are saved like those under Domains, which they have
/// to match.
pub(super) fn read_pages(webs: &[Web]) -> Result<Vec<Web>> {
    let read = |web: &Web| {
        if web.shares.is_some() {
            return Err(Error::invalid("web", "Only one-click services can share an address."));
        }
        let host = web.host.as_deref().map(|host| read_name("web", host)).transpose()?;
        Ok(Web { host, ..web.clone() })
    };
    webs.iter().map(read).collect()
}

/// Everything a person, a ready-made service or an import gives us for a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stack {
    /// The Compose file. Empty if it comes from Git.
    #[serde(with = "for_sealing")]
    pub compose: Secret,
    /// The values for `${NAME}`.
    #[serde(with = "for_sealing_map")]
    pub env: BTreeMap<String, Secret>,
    /// Files next to the Compose file, such as `files/nginx.conf`. `${NAME}` in them is filled in.
    /// One that starts with `#!` can be run.
    #[serde(with = "for_sealing_map")]
    pub files: BTreeMap<String, Secret>,
    /// Empty means the only page there is.
    pub web: Vec<Web>,
    /// Where the Compose file is in the repo. Empty means one of the usual names.
    pub path: Option<String>,
    /// Whether the ports in the file are opened on the server. Websites do not need it.
    pub open_ports: bool,
    /// The folders of the server that it may use, such as `/mnt/films`, or `/mnt/films:ro` to only
    /// read it. Needs `servers.mount`.
    pub server_folders: Vec<String>,
    /// The connections to registries that its private images come from.
    #[serde(default)]
    pub registries: Vec<String>,
    /// The private images that its Dockerfiles may use.
    #[serde(default)]
    pub base_images: Vec<BaseImage>,
    /// For each service that sets no limit itself.
    pub memory_mb: u64,
    pub timeout_seconds: u32,
}

impl Stack {
    pub fn new(compose: impl Into<String>) -> Self {
        let StackSettings { memory_mb, timeout_seconds, .. } = StackSettings::default();
        Self {
            compose: Secret::from(compose.into()),
            env: BTreeMap::new(),
            files: BTreeMap::new(),
            web: Vec::new(),
            path: None,
            open_ports: false,
            server_folders: Vec::new(),
            registries: Vec::new(),
            base_images: Vec::new(),
            memory_mb,
            timeout_seconds,
        }
    }

    /// Checks everything that can be known before the first start.
    pub fn check(&self) -> Result<Checked> {
        let env = |name: &str| self.env.get(name).map(|value| value.expose().to_owned());
        self.settings().check()?;
        check_files(&self.files)?;
        let mut checked = check_file(
            self.compose.expose(),
            &self.web,
            &self.server_folders,
            self.open_ports,
            0,
            &env,
        )?;
        // A file that comes with it is no data, also where nobody wrote `:ro`.
        let comes_with = |path: &String| {
            path.strip_prefix("./").is_some_and(|path| self.files.contains_key(path))
        };
        checked.warnings.append(&mut checked.copies);
        checked.data.retain(|path| !comes_with(path));
        // Like in Docker Compose, the file .env next to it has values too.
        let beside = self.files.get(".env");
        let beside = beside.map(|text| read_env_file(text.expose(), &self.env)).transpose()?;
        for name in beside.unwrap_or_default().keys() {
            checked.missing.remove(name);
        }
        // Each deploy gets it from Podnest.
        checked.missing.remove("PODNEST_URL");
        Ok(checked)
    }

    /// Without the sealed part.
    fn settings(&self) -> StackSettings {
        StackSettings {
            sealed: None,
            path: self.path.clone(),
            web: self.web.clone(),
            open_ports: self.open_ports,
            server_folders: self.server_folders.clone(),
            registries: self.registries.clone(),
            base_images: self.base_images.clone(),
            memory_mb: self.memory_mb,
            timeout_seconds: self.timeout_seconds,
            ..Default::default()
        }
    }

    /// What `services.settings` and `deploys.settings` hold for it.
    pub fn seal(&self, cx: &Cx, service_id: &str) -> Result<StackSettings> {
        let mut settings = self.settings();
        let (compose, files) = (self.compose.clone(), self.files.clone());
        let content = Content { compose, files, raw: BTreeMap::new() };
        settings.seal(cx, service_id, &content)?;
        settings.count_content(&content, &self.env);
        Ok(settings)
    }
}

/// What a check found, for the person who decides.
#[derive(Default)]
pub struct Checked {
    /// The image or the build folder of each service.
    pub images: BTreeMap<String, String>,
    /// What holds its data: its volumes, and the folders of the project that it can write.
    pub data: BTreeSet<String>,
    pub warnings: Vec<String>,
    /// Which services run several times, and which do not although the file asks for it. Only for a
    /// project without Docker Swarm.
    pub copies: Vec<String>,
    /// The variables without a value.
    pub missing: BTreeSet<String>,
}

/// What a missing value means. Some of them can be on purpose, so it is no mistake.
pub fn missing_warning(missing: &BTreeSet<String>) -> Option<String> {
    let names = missing.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
    let (have, they) = if missing.len() == 1 { ("has", "it is") } else { ("have", "they are") };
    (!missing.is_empty()).then(|| {
        format!(
            "{names} {have} no value, so {they} empty in the file. Add a missing password before the \
             first deploy, because a database keeps the one of its first start. For a $ that starts \
             no name, write $$."
        )
    })
}

/// Missing values are no mistake yet, because they can still be added. `levels` is how many folders
/// of the repository are above the file.
pub fn check_file(
    text: &str,
    web: &[Web],
    server_folders: &[String],
    open_ports: bool,
    levels: usize,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Checked> {
    let mut warnings = Vec::new();
    let project = Project::read(text, env).or_else(|error| {
        let made_up = |name: &str| env(name).or_else(|| Some("1".to_owned()));
        let project = Project::read_with(text, &made_up, env);
        warnings.push(error.public_message());
        project.map_err(|_| error)
    })?;
    project.check_inside(levels)?;
    // With values that are still missing, an address may be a wrong guess. The deploy knows it.
    if open_ports && warnings.is_empty() {
        project.check_ports()?;
    }
    let missing = project.folders_not_in(server_folders);
    if !missing.is_empty() {
        let message = format!(
            "The file uses folders of the server that nobody agreed to: {}. The owner of this \
             install can allow them with the setting server_folders. A volume needs no permission.",
            missing.join(", ")
        );
        return Err(Error::invalid("server_folders", message));
    }
    warnings.extend(folders_warning("project", server_folders));
    if let Some(web) = web.iter().find(|web| !project.services.contains_key(&web.service)) {
        let message = format!("The file has no service {}.", web.service);
        return Err(Error::invalid("web", message));
    }
    if web.is_empty() && project.guess_web().is_none() {
        warnings.push(
            "It gets no web address, because the file does not say which service is the website. \
             Choose one in its settings."
                .to_owned(),
        );
    }
    let copies = project.copies(open_ports, &BTreeSet::new()).1;
    warnings.extend(project.notes);
    let images = project
        .services
        .iter()
        .map(|(name, service)| {
            let build = service.build.as_ref().map(|build| shown_path(&build.context));
            (name.clone(), build.or_else(|| service.image.clone()).unwrap_or_default())
        })
        .collect();
    let mounts = project.services.values().flat_map(|service| &service.mounts);
    let data = mounts.filter(|mount| !mount.read_only).filter_map(|mount| match &mount.from {
        Source::Volume(name) => Some(name.clone()),
        Source::Project(path) => Some(shown_path(path)),
        Source::Server(_) => None,
    });
    Ok(Checked { images, data: data.collect(), warnings, copies, missing: project.missing })
}

/// Fails if a folder has a wrong path, or lies in another one that the app can write.
pub fn check_server_folders(all: &[String]) -> Result<()> {
    if let Some(wrong) = all.iter().find(|text| server_folder(text).is_none()) {
        let message = format!("\"{wrong}\" is not a folder like /mnt/films or /mnt/films:ro.");
        return Err(Error::invalid("server_folders", message));
    }
    // An app that can write in the outer one could make the inner one a link to anywhere.
    let folders = || all.iter().filter_map(|text| server_folder(text));
    for (outer, _) in folders().filter(|(_, read_only)| !read_only) {
        let within = |path: &str| path.strip_prefix(&*outer).is_some_and(|p| p.starts_with('/'));
        if let Some((inner, _)) = folders().find(|(path, _)| within(path)) {
            let message = format!(
                "{inner} is inside {outer}, which may be written. Allow only one of them, or \
                 let {outer} only be read, with :ro at its end."
            );
            return Err(Error::invalid("server_folders", message));
        }
    }
    Ok(())
}

/// What the owner agrees to with these folders.
pub fn folders_warning(what: &str, server_folders: &[String]) -> Option<String> {
    (!server_folders.is_empty()).then(|| {
        format!(
            "Everyone who can deploy this {what}, go back to another version of it, push to its \
             repository or change its env vars can use these folders of the server: {}. Do not give \
             another {what} a folder inside one of them, because this {what} could replace it.",
            server_folders.join(", ")
        )
    })
}

fn check_files(files: &BTreeMap<String, Secret>) -> Result<()> {
    let wrong = |message: String| Err(Error::invalid("files", message));
    for path in files.keys() {
        let fine = project_path(path).is_some_and(|plain| plain == *path && !plain.is_empty());
        if !fine || path.starts_with(".podnest") {
            return wrong(format!("\"{path}\" is not a path inside the project's folder."));
        }
    }
    let size: usize = files.values().map(|text| text.expose().len()).sum();
    if files.len() > MOST_FILES || size > MOST_FILE_BYTES {
        return wrong(format!("There is room for {MOST_FILES} files with 4 MB together."));
    }
    Ok(())
}

/// The part of a project that can hold passwords, so it is sealed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    #[serde(with = "for_sealing")]
    pub compose: Secret,
    #[serde(with = "for_sealing_map")]
    pub files: BTreeMap<String, Secret>,
    /// Files from Git in base64. They stay as they are.
    #[serde(default, with = "for_sealing_map")]
    pub raw: BTreeMap<String, Secret>,
}

/// `services.settings` of a project, and `deploys.settings` of each of its versions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StackSettings {
    /// `Content`. In a service whose file comes from Git, only the files that it has next to those.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sealed: Option<String>,
    pub path: Option<String>,
    pub web: Vec<Web>,
    pub open_ports: bool,
    /// What the owner of the install agreed to. Any other folder in the file is refused.
    pub server_folders: Vec<String>,
    /// Connections. An image gets the login of the one that is for its registry.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub registries: Vec<String>,
    /// The private images that its Dockerfiles may use. A build gets no others from their
    /// registries, except Docker's official ones, because whoever can push writes the Dockerfile.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub base_images: Vec<BaseImage>,
    /// Where its services with a `build` are built.
    #[serde(skip_serializing_if = "is_usual_place")]
    pub build_on: BuildPlace,
    pub memory_mb: u64,
    pub timeout_seconds: u32,
    /// What the whole file may use, for the limits of a team. Empty until it is known: a file from
    /// Git is first read by a deploy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_memory_mb: Option<u64>,
    /// Also empty if one of the services has no processor limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_cpu_milli: Option<u64>,
    /// Runs on all servers of the Docker Swarm that its server is in. Only `swarm.set` changes it,
    /// for the next deploy.
    pub swarm: bool,
    /// Only in a service: a person stopped it.
    pub stopped: bool,
    /// Only in a service. A newer time makes all containers again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restarted_at: Option<i64>,
    /// The same for one service of it alone.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub parts_restarted_at: BTreeMap<String, i64>,
    /// Only in a deploy: the images made for it, by service.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub images: BTreeMap<String, String>,
    /// Only in a deploy: the IDs of those that were downloaded, by service. A service whose image is
    /// still the same keeps running.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub image_ids: BTreeMap<String, String>,
    /// Only in a deploy: what Podnest tells about it, such as `PODNEST_COMMIT`. Only for places that
    /// name it, or every deploy would restart everything.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub facts: BTreeMap<String, String>,
    /// Only in a deploy: the values in its env files are filled in. Versions from before this was
    /// so keep what they started with.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fills_env_files: bool,
    /// Only in a deploy: it opens UDP ports, and all ports of the server for the same port of a
    /// service. Versions from before open what they always did, so that no update restarts them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub opens_all_ports: bool,
    /// Only in a deploy: a volume without a name is never one that has a name too. Where it was so
    /// before, it stays, because the data is there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_volumes: bool,
    /// Only in a deploy, until it has worked once: nobody named its page. It may be no website.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub guessed_page: bool,
    /// Only in a deploy: its only open port, which does not speak HTTP, such as that of a game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_a_website: Option<Web>,
    /// Only in a deploy: services that were seen to end well, in a file that does not say whether
    /// they start again.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub run_once: BTreeSet<String>,
    /// Only in a deploy: `COMPOSE_PROFILES` chooses services. Versions from before run without them,
    /// and have no images for them.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reads_profiles: bool,
    /// Only in a deploy: the services that run more than once, and how often. Versions from before
    /// run each once.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub copies: BTreeMap<String, u32>,
    /// The network name by which visitors reach a service that replaced another without a stop.
    /// The others have the name of their container.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub doors: BTreeMap<String, String>,
}

fn is_usual_place(place: &BuildPlace) -> bool {
    *place == BuildPlace::Server
}

impl Default for StackSettings {
    fn default() -> Self {
        Self {
            sealed: None,
            path: None,
            web: Vec::new(),
            open_ports: false,
            server_folders: Vec::new(),
            registries: Vec::new(),
            base_images: Vec::new(),
            build_on: BuildPlace::Server,
            memory_mb: 1024,
            // Many ready-made services prepare their database at the first start.
            timeout_seconds: 300,
            total_memory_mb: None,
            total_cpu_milli: None,
            swarm: false,
            stopped: false,
            restarted_at: None,
            parts_restarted_at: BTreeMap::new(),
            images: BTreeMap::new(),
            image_ids: BTreeMap::new(),
            facts: BTreeMap::new(),
            fills_env_files: false,
            opens_all_ports: false,
            own_volumes: false,
            guessed_page: false,
            not_a_website: None,
            run_once: BTreeSet::new(),
            reads_profiles: false,
            copies: BTreeMap::new(),
            doors: BTreeMap::new(),
        }
    }
}

impl StackSettings {
    pub fn read(settings: &Value) -> Result<Self> {
        serde_json::from_value(settings.clone()).internal()
    }

    pub fn to_json(&self) -> Value {
        json!(self)
    }

    /// What a copy of the project takes over. It gets nothing that only one can have, such as a port
    /// of the server, nor what the owner agreed to only for the original. The sealed part can only
    /// be opened for the original, so whoever copies it has to seal it again.
    pub fn for_copy(mut self) -> Self {
        self.open_ports = false;
        self.server_folders = Vec::new();
        self.swarm = false;
        self.stopped = false;
        self.restarted_at = None;
        self.parts_restarted_at = BTreeMap::new();
        // Its pages get addresses of their own, each once.
        let mut pages: Vec<Web> = Vec::new();
        for web in std::mem::take(&mut self.web) {
            if !pages.iter().any(|page| (&page.service, page.port) == (&web.service, web.port)) {
                pages.push(Web { host: None, ..web });
            }
        }
        self.web = pages;
        self
    }

    /// The settings without the sealed part, for the history and the API.
    pub fn shown(&self) -> Value {
        json!(Self { sealed: None, ..self.clone() })
    }

    /// What a person can change, without whether it runs and what a deploy found out.
    pub fn chosen(&self) -> Value {
        let mut chosen = self.clone();
        chosen.stopped = false;
        chosen.restarted_at = None;
        chosen.parts_restarted_at = BTreeMap::new();
        chosen.count(None);
        chosen.shown()
    }

    /// Saves what the services of a file may use together, or that this is not known.
    pub fn count(&mut self, project: Option<&Project>) {
        let totals =
            project.map(|project| project.totals(self.memory_mb, self.swarm, &self.copies));
        self.total_memory_mb = totals.map(|(memory, _)| memory);
        self.total_cpu_milli = totals.and_then(|(_, cpu)| cpu);
    }

    /// Never counts less than the version that runs, so that a file nobody deployed frees nothing.
    pub fn count_at_least(&mut self, live: &Self) {
        let Some(live_memory) = live.total_memory_mb else { return };
        let known = self.total_memory_mb.is_some();
        self.total_memory_mb = self.total_memory_mb.max(Some(live_memory));
        // Without a limit for the processor, there is nothing larger.
        self.total_cpu_milli = match (self.total_cpu_milli, live.total_cpu_milli) {
            (Some(own), Some(live)) => Some(own.max(live)),
            (None, live) if !known => live,
            _ => None,
        };
    }

    /// Whether it may use more than the other. Without a limit for the processor, there is nothing
    /// larger. If a sum is not known, it counts as more.
    pub fn is_more_than(&self, other: &Self) -> bool {
        let (Some(own), Some(memory)) = (self.total_memory_mb, other.total_memory_mb) else {
            return true;
        };
        let more_cpu = other
            .total_cpu_milli
            .is_some_and(|other| self.total_cpu_milli.is_none_or(|own| own > other));
        own > memory || more_cpu
    }

    /// The same before a deploy, when some values may still be missing. The deploy counts again.
    /// Values in the file `.env` next to it count too, like in Docker Compose.
    pub fn count_content(&mut self, content: &Content, env: &BTreeMap<String, Secret>) {
        let beside = content.files.get(".env");
        let beside = beside.and_then(|text| read_env_file(text.expose(), env).ok());
        let beside = beside.unwrap_or_default();
        let env = |name: &str| {
            env.get(name).or_else(|| beside.get(name)).map(|value| value.expose().to_owned())
        };
        let text = content.compose.expose();
        // A made-up value must not take the place of the one that the file names for this case.
        let needed = needed(text, &env);
        let made_up =
            |name: &str| env(name).or_else(|| needed.contains(name).then(|| "1".to_owned()));
        let project = Project::read(text, &env).or_else(|_| Project::read(text, &made_up));
        self.count(project.ok().as_ref());
    }

    pub fn check(&self) -> Result<()> {
        if !(16..=4_194_304).contains(&self.memory_mb) {
            return Err(Error::invalid("memory_mb", "It must be between 16 and 4194304."));
        }
        if !(1..=3600).contains(&self.timeout_seconds) {
            return Err(Error::invalid("timeout_seconds", "It must be between 1 and 3600."));
        }
        if self.path.as_deref().is_some_and(|path| project_path(path).is_none_or(|p| p.is_empty()))
        {
            return Err(Error::invalid("path", "The file must be inside the repo."));
        }
        check_server_folders(&self.server_folders)?;
        if self.build_on == BuildPlace::Github {
            return Err(Error::invalid("build_on", "GitHub builds only apps, not projects."));
        }
        BaseImage::check(&self.base_images)?;
        for (n, web) in self.web.iter().enumerate() {
            if web.port == 0 {
                return Err(Error::invalid("web", "A port is a number from 1 to 65535."));
            }
            let odd = |c: char| c.is_whitespace() || c.is_control();
            if !web.path.starts_with('/') || web.path.contains(odd) {
                return Err(Error::invalid("web", "A path starts with / and has no spaces."));
            }
            let fine = |c: char| c.is_ascii_alphanumeric() || ".-*".contains(c);
            if web.host.as_ref().is_some_and(|host| host.is_empty() || !host.chars().all(fine)) {
                return Err(Error::invalid("web", "A domain looks like shop.example.com."));
            }
            if let Some(shares) = &web.shares {
                let main = self.web.iter().find(|web| shares.with(web));
                if main.is_none_or(|main| main.shares.is_some()) {
                    let message = "A page can only share the address of a page that has its own.";
                    return Err(Error::invalid("web", message));
                }
                // One that Caddy refuses would hold up every change of every app.
                check_path(&web.path).map_err(|e| Error::invalid("web", e.public_message()))?;
                if web.path == "/" {
                    let message = "A page that shares an address needs a path of its own.";
                    return Err(Error::invalid("web", message));
                }
            }
            let same = |other: &Web| (&other.service, other.port) == (&web.service, web.port);
            if web.host.is_none() && self.web[..n].iter().any(|w| w.host.is_none() && same(w)) {
                return Err(Error::invalid("web", "The same page is there twice."));
            }
        }
        Ok(())
    }

    /// Seals the file and the files next to it. It can only be opened for the same service.
    pub fn seal(&mut self, cx: &Cx, service_id: &str, content: &Content) -> Result<()> {
        let bytes = serde_json::to_vec(content).internal()?;
        self.sealed = Some(cx.secrets.seal(&bytes, &place(service_id))?);
        Ok(())
    }

    /// Saves the files that a project from Git has next to those from there.
    pub fn seal_own_files(
        &mut self,
        cx: &Cx,
        service_id: &str,
        files: &BTreeMap<String, Secret>,
    ) -> Result<()> {
        self.sealed = None;
        if files.is_empty() {
            return Ok(());
        }
        self.seal(cx, service_id, &Content { files: files.clone(), ..Default::default() })
    }

    /// Only for a service whose file comes from Git. One that was pasted in before may have left its
    /// files behind, which are not meant.
    pub fn own_files(&self, cx: &Cx, service_id: &str) -> Result<BTreeMap<String, Secret>> {
        let content = self.open(cx, service_id)?;
        Ok(if content.compose.expose().is_empty() { content.files } else { BTreeMap::new() })
    }

    /// The values in an env file of this version. Those in `own` are the project's env vars.
    pub fn read_env_file(
        &self,
        text: &str,
        own: &BTreeMap<String, Secret>,
    ) -> Result<BTreeMap<String, Secret>> {
        if self.fills_env_files { read_env_file(text, own) } else { Ok(read_old_env_file(text)) }
    }

    /// Whether this version fills in the variable.
    pub fn reads(&self, name: &str) -> bool {
        self.reads_profiles || name != PROFILES
    }

    /// Empty if the file comes from Git and was not fetched yet.
    pub fn open(&self, cx: &Cx, service_id: &str) -> Result<Content> {
        let Some(sealed) = &self.sealed else { return Ok(Content::default()) };
        serde_json::from_slice(&cx.secrets.open(sealed, &place(service_id))?).internal()
    }

    /// The services in the file, sorted. Empty if the file is not known yet.
    pub fn names(&self, cx: &Cx, service_id: &str) -> Result<Vec<String>> {
        let content = self.open(cx, service_id)?;
        let project = Project::read(content.compose.expose(), &|_| Some("1".to_owned()));
        Ok(project.map(|project| project.services.into_keys().collect()).unwrap_or_default())
    }
}

fn place(service_id: &str) -> String {
    format!("services.compose:{service_id}")
}

/// Like `for_sealing`, for many values.
pub mod for_sealing_map {
    use std::collections::BTreeMap;

    use podnest_core::Secret;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        values: &BTreeMap<String, Secret>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map(values.iter().map(|(name, value)| (name, value.expose())))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, Secret>, D::Error> {
        BTreeMap::deserialize(deserializer)
    }
}
