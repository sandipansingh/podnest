use std::collections::BTreeMap;

use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, services},
    kinds::{ConnectionKind, ServiceKind},
};
use podnest_integrations::registries::registry_of;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::docker::DockerOptions;
use crate::{
    LOCAL_SERVER, Target,
    areas::{
        compose::split_words,
        connections::{find_in_team, target_of},
    },
};

/// The settings of an app. Only what differs from the default is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    pub reach: Reach,
    pub build: BuildMethod,
    pub build_on: BuildPlace,
    /// A Dockerfile that a person pasted, sealed. Use `open_dockerfile`, and never show it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(ignore)]
    pub dockerfile: Option<String>,
    /// The private images that the app's Dockerfile may use. A build gets no others from their
    /// registries, except Docker's official ones, because whoever can push writes the Dockerfile.
    pub base_images: Vec<BaseImage>,
    /// The private repositories that the Git submodules of the app's code may come from. Podnest signs
    /// in for no others, because whoever can push writes the addresses. Everyone who can push to the
    /// app's repository can read these too.
    pub submodules: Vec<PrivateSubmodule>,
    /// Replaces the command that installs what the app needs. This one, `build_command` and
    /// `output_dir` are for builds without a Dockerfile, with Railpack or Nixpacks.
    pub install_command: Option<String>,
    /// Replaces the command that builds the app.
    pub build_command: Option<String>,
    /// The folder with the finished files of a website, such as `dist`. Only these files are then
    /// served, and no program of the app runs.
    pub output_dir: Option<String>,
    /// The text of a `git diff`, which changes the code before each build. It is not secret.
    pub patch: Option<String>,
    /// Replaces the command of the image. It runs in a shell.
    pub start_command: Option<String>,
    /// What the image's own program gets, in place of the arguments that the image has, such as
    /// `tunnel run`. Quotes work as in a shell, but no shell runs: `$NAME` stays as it is. So it also
    /// works for an image without a shell. Not together with `start_command`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_arguments: Option<String>,
    /// Runs once in each new version before it goes live, such as database migrations. If it fails,
    /// the old version stays. It runs in a shell, with the app's env vars and network.
    pub before_live_command: Option<String>,
    /// After how many minutes `before_live_command` is stopped and the deploy fails, 1 to 1440. Empty
    /// means 60.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_live_minutes: Option<u32>,
    /// Runs once in each new version right after it went live, such as to fill a cache. If it fails,
    /// the version stays live and its deploy says so. Not when going back. It runs in a shell inside
    /// the app's container.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_live_command: Option<String>,
    /// A new push also stops a build of this app that an older push started. Off, the older one still
    /// goes live first. A deploy whose image is finished always goes on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub newest_build_only: bool,
    /// Leaves the folder `.git` in the code for a build from a Dockerfile, such as for `git rev-parse
    /// HEAD`. It holds only the commit that is deployed, and no sign-in.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_git: bool,
    /// The port the app listens on, also passed as `PORT`. Empty means the one of the image, or 8080.
    pub port: Option<u16>,
    /// The app speaks only HTTPS at its port, so Podnest asks it over HTTPS too. Its certificate is
    /// not checked, because nobody outside of the server can come between the two. Only with one copy.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub https_inside: bool,
    /// A deploy goes live when this address answers with anything below 500.
    pub health_path: String,
    pub health_timeout_seconds: u32,
    pub memory_mb: u64,
    /// 1000 is one processor core. Empty means no limit.
    pub cpu_milli: Option<u64>,
    /// How many copies of the app run on each of its servers, 1 to 10. Visitors are shared between
    /// them, and each may use the whole `memory_mb` and `cpu_milli`. Not for an app with volumes.
    pub copies: u16,
    /// Lets Podnest run more copies while they are busy, up to this number, and fewer again when it is
    /// quiet, but never fewer than `copies`. Busy means 70 percent of `cpu_milli`, or of one core.
    /// Empty means always `copies`. All of them count for the limits of the team. Only on one server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub most_copies: Option<u16>,
    /// Saves a copy of the app's database before each new version starts. If that fails, the new
    /// version does not start.
    pub save_database: bool,
    /// Watches a new version for its first 10 minutes. If clearly more visitors get server errors
    /// than with the version before, that one goes live again. It needs the app's request log. It
    /// does not happen if the structure of the app's database changed, but Podnest knows only a
    /// database that it runs in the same environment. With another one, leave this off if new
    /// versions change the structure.
    pub undo_on_errors: bool,
    /// Nothing of it runs but its scheduled jobs, each in a container of its own made from the live
    /// version. A deploy then only builds the new version. Needs `reach` to be `nobody`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub only_jobs: bool,
    /// Stops the live version before a new one starts, for an app that locks its files or may run only
    /// once. The app is offline meanwhile. If the new version does not work, the live one starts again.
    pub stop_first: bool,
    /// Nothing that is pushed starts a deploy, and Podnest does not look for new commits. A person,
    /// the API and deploy hooks still deploy. Previews go on.
    pub deploy_by_hand: bool,
    #[serde(skip_serializing_if = "is_usual")]
    pub docker: Box<DockerOptions>,
    /// The app speaks HTTP/2 without TLS on its port, as gRPC servers do, and nothing else there.
    /// Visitors reach it over HTTPS. A deploy goes live when the app says hello in HTTP/2. Not with
    /// several copies.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub grpc: bool,
}

fn is_usual(options: &DockerOptions) -> bool {
    *options == DockerOptions::default()
}

/// Who can open an app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Everyone, at its addresses.
    #[default]
    Public,
    /// Only the other apps in its environment. It has no address on the internet.
    Private,
    /// Nobody, because it opens no port, such as a worker, a queue reader or a chat bot. A new
    /// version goes live when it keeps running.
    Nobody,
}

impl Reach {
    /// What a person wants for a service now. This decides whether visitors get in, so a value that
    /// cannot be read lets nobody in. Only apps have this setting.
    pub fn of(service: &services::Model) -> Self {
        match service.kind {
            ServiceKind::App => Self::read(&service.settings.0),
            _ => Self::Public,
        }
    }

    /// What the settings of an app or of one of its deploys say.
    pub fn read(settings: &Value) -> Self {
        match &settings["reach"] {
            Value::Null => Self::Public,
            reach => Self::deserialize(reach).unwrap_or(Self::Nobody),
        }
    }

    /// Whether visitors may be sent to a version of an app. What the app is set to now counts, also
    /// for older versions. One that was made without a port has nothing to answer with.
    pub fn lets_visitors_in(service: &services::Model, deploy: &deploys::Model) -> bool {
        Self::of(service) == Self::Public && !Self::opens_no_port(deploy)
    }

    pub fn opens_no_port(deploy: &deploys::Model) -> bool {
        Self::read(&deploy.settings.0) == Self::Nobody
    }
}

/// The domain below which everything on this server has an address by itself. The `*` record leads to
/// Podnest's own server, whose Caddy does not know what runs on others. There, only a domain of a
/// person leads to an app.
pub fn free_domain<'a>(apps_domain: Option<&'a str>, server_id: &str) -> Option<&'a str> {
    apps_domain.filter(|_| server_id == LOCAL_SERVER)
}

/// A private image that a Dockerfile starts from or copies from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BaseImage {
    /// Its name without a version, such as `ghcr.io/acme/base`.
    pub image: String,
    /// The connection to its registry.
    pub connection_id: String,
}

/// A private repository that is used as a Git submodule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PrivateSubmodule {
    /// The host's own name for it, as `GET /connections/{id}/repos` gives it, such as `acme/lib`.
    pub repo: String,
    /// The connection that may read it.
    pub connection_id: String,
}

/// Whose machines do the work of a build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuildPlace {
    /// The server Podnest runs on.
    #[default]
    Server,
    /// A server with the role `build`, so that the server of the app has no work with it. Podnest
    /// picks one that this team may use and that has the same kind of processor.
    BuildServer,
    /// GitHub's machines. The repository needs the file that `GET /services/{id}/github-workflow`
    /// gives.
    Github,
}

/// Every answer with the app holds it, and every deploy keeps a copy.
const LONGEST_PATCH: usize = 64 * 1024;
const LONGEST_COMMAND: usize = 4000;
/// Of an app on each of its servers.
pub const MOST_COPIES: u16 = 10;
const MOST_BASE_IMAGES: usize = 20;
const MOST_SUBMODULES: usize = 20;

/// How the code becomes an image.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildMethod {
    /// The repo's `Dockerfile` if there is one, otherwise Railpack.
    #[default]
    Auto,
    Dockerfile {
        path: String,
        /// The stage to stop at. Nothing means the last one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stage: Option<String>,
    },
    /// Serves a folder of finished files.
    Static {
        dir: String,
        /// Shows `index.html` for every address without a file, for apps whose program in the
        /// browser knows the pages.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        single_page: bool,
    },
    Railpack,
    Nixpacks,
    /// Heroku's buildpacks.
    Heroku,
    /// Paketo's buildpacks.
    Paketo,
}

impl BuildMethod {
    /// Whether it finds out by itself which commands build the app, and takes others.
    pub fn takes_commands(&self) -> bool {
        matches!(self, Self::Auto | Self::Railpack | Self::Nixpacks)
    }

    /// Whether only the server can build this way, and not GitHub.
    pub fn only_here(&self) -> bool {
        matches!(self, Self::Nixpacks | Self::Heroku | Self::Paketo)
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            reach: Reach::Public,
            build: BuildMethod::Auto,
            build_on: BuildPlace::Server,
            dockerfile: None,
            base_images: Vec::new(),
            submodules: Vec::new(),
            install_command: None,
            build_command: None,
            output_dir: None,
            patch: None,
            start_command: None,
            start_arguments: None,
            before_live_command: None,
            before_live_minutes: None,
            after_live_command: None,
            newest_build_only: false,
            keep_git: false,
            port: None,
            https_inside: false,
            health_path: "/".to_owned(),
            health_timeout_seconds: 60,
            memory_mb: 512,
            cpu_milli: None,
            copies: 1,
            most_copies: None,
            save_database: false,
            docker: Box::default(),
            undo_on_errors: false,
            only_jobs: false,
            stop_first: false,
            deploy_by_hand: false,
            grpc: false,
        }
    }
}

impl AppSettings {
    /// `start_arguments`, one by one.
    pub fn arguments(&self) -> Option<Vec<String>> {
        split_words(self.start_arguments.as_deref()?)
    }

    /// Reads and checks saved settings.
    pub fn read(settings: &Value) -> Result<Self> {
        // One at a time, so that the message can name the wrong one.
        for (name, value) in settings.as_object().into_iter().flatten() {
            let one = Value::Object([(name.clone(), value.clone())].into_iter().collect());
            if serde_json::from_value::<Self>(one).is_err() {
                return Err(wrong(name, "It does not exist or has the wrong kind of value."));
            }
        }
        let read: Self = serde_json::from_value(settings.clone())
            .map_err(|_| Error::invalid("settings", "The settings are not valid."))?;
        read.check()?;
        Ok(read)
    }

    /// Without the sealed text, for the API.
    pub fn shown(&self) -> Value {
        json!(Self { dockerfile: None, ..self.clone() })
    }

    fn check_https(&self) -> Result<()> {
        let several = self.copies > 1 || self.most_copies.is_some_and(|most| most > 1);
        let files = self.output_dir.is_some() || matches!(self.build, BuildMethod::Static { .. });
        let why = match (several, files) {
            (true, _) => "It works only with one copy of the app.",
            (_, true) => {
                "Podnest serves the finished files of a website itself, without HTTPS inside."
            }
            _ => return Ok(()),
        };
        Err(wrong("https_inside", why))
    }

    fn check(&self) -> Result<()> {
        if self.port == Some(0) {
            return Err(wrong("port", "It must be between 1 and 65535."));
        }
        let path = &self.health_path;
        if !path.starts_with('/') || path.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(wrong("health_path", "It must start with / and have no spaces."));
        }
        if !(1..=3600).contains(&self.health_timeout_seconds) {
            return Err(wrong("health_timeout_seconds", "It must be between 1 and 3600."));
        }
        // Docker refuses less than 6 MB.
        if !(16..=4_194_304).contains(&self.memory_mb) {
            return Err(wrong("memory_mb", "It must be between 16 and 4194304."));
        }
        if self.cpu_milli.is_some_and(|cpu| !(10..=1_024_000).contains(&cpu)) {
            return Err(wrong("cpu_milli", "It must be between 10 and 1024000."));
        }
        if !(1..=MOST_COPIES).contains(&self.copies) {
            return Err(wrong("copies", &format!("It must be between 1 and {MOST_COPIES}.")));
        }
        if self.most_copies.is_some_and(|most| !(self.copies..=MOST_COPIES).contains(&most)) {
            let why = format!("It must be between the number of copies and {MOST_COPIES}.");
            return Err(wrong("most_copies", &why));
        }
        if self.https_inside {
            self.check_https()?;
        }
        self.docker.check(self.memory_mb)?;
        if self.grpc && self.most_copies.unwrap_or(self.copies) > 1 {
            return Err(wrong("grpc", "An app that speaks gRPC can only have one copy."));
        }
        if self.grpc && self.https_inside {
            return Err(wrong(
                "grpc",
                "Podnest speaks gRPC with an app only without TLS, so switch off HTTPS inside.",
            ));
        }
        if self.grpc && matches!(self.build, BuildMethod::Static { .. }) {
            return Err(wrong("grpc", "A folder of finished files does not speak gRPC."));
        }
        if self.start_command.as_deref().is_some_and(|command| command.trim().is_empty()) {
            return Err(wrong("start_command", "It is empty. Remove it to use the default."));
        }
        if let Some(arguments) = &self.start_arguments {
            if self.start_command.is_some() {
                return Err(wrong("start_arguments", "Use either a start command or arguments."));
            }
            if arguments.trim().is_empty() {
                return Err(wrong("start_arguments", "It is empty. Remove it to use the default."));
            }
            if split_words(arguments).is_none() {
                return Err(wrong("start_arguments", "A quote in it stays open."));
            }
        }
        if self.before_live_command.as_deref().is_some_and(|command| command.trim().is_empty()) {
            return Err(wrong("before_live_command", "It is empty. Remove it to run nothing."));
        }
        if self.before_live_minutes.is_some_and(|minutes| !(1..=1440).contains(&minutes)) {
            return Err(wrong(
                "before_live_minutes",
                "It must be between 1 and 1440, which is a day.",
            ));
        }
        if self.after_live_command.as_deref().is_some_and(|command| command.trim().is_empty()) {
            return Err(wrong("after_live_command", "It is empty. Remove it to run nothing."));
        }
        if self.patch.as_deref().is_some_and(|patch| patch.trim().is_empty()) {
            return Err(wrong("patch", "It is empty. Remove it to change nothing."));
        }
        if self.patch.as_ref().is_some_and(|patch| patch.len() > LONGEST_PATCH) {
            return Err(wrong("patch", "It may have at most 64 KB."));
        }
        if self.reach == Reach::Nobody && matches!(self.build, BuildMethod::Static { .. }) {
            return Err(wrong(
                "reach",
                "A folder of finished files is a website, so it needs visitors.",
            ));
        }
        if self.only_jobs && self.reach != Reach::Nobody {
            return Err(wrong("only_jobs", "Nobody can open an app that only has scheduled jobs."));
        }
        BaseImage::check(&self.base_images)?;
        PrivateSubmodule::check(&self.submodules)?;
        if let BuildMethod::Dockerfile { stage: Some(stage), .. } = &self.build {
            let plain = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
            if !stage.starts_with(|c: char| c.is_ascii_alphanumeric()) || !stage.chars().all(plain)
            {
                return Err(wrong("stage", "Write the name that is after AS in the Dockerfile."));
            }
        }
        for (name, value) in [
            ("install_command", &self.install_command),
            ("build_command", &self.build_command),
            ("output_dir", &self.output_dir),
        ] {
            let Some(value) = value else { continue };
            if value.trim().is_empty() {
                return Err(wrong(name, "It is empty. Remove it to use the default."));
            }
            if value.chars().any(char::is_control) || value.len() > LONGEST_COMMAND {
                return Err(wrong(name, "It must be one line with at most 4,000 letters."));
            }
            if !self.build.takes_commands() {
                return Err(wrong(name, "It works only with Railpack and Nixpacks."));
            }
        }
        if let Some(dir) = &self.output_dir {
            super::source::inside("output_dir", dir)?;
            // It would show the source code to everyone.
            if dir.split('/').all(|part| part.is_empty() || part == ".") {
                return Err(wrong("output_dir", "Choose a folder that holds only finished files."));
            }
        }
        if let BuildMethod::Dockerfile { path, .. } | BuildMethod::Static { dir: path, .. } =
            &self.build
        {
            super::source::inside("build", path)?;
        }
        if self.build_on == BuildPlace::Github && self.build.only_here() {
            return Err(wrong(
                "build_on",
                "Nixpacks and buildpacks work only on this server. Build there, or use Railpack.",
            ));
        }
        Ok(())
    }
}

impl BaseImage {
    pub(crate) fn check(all: &[Self]) -> Result<()> {
        if all.len() > MOST_BASE_IMAGES {
            let why = format!("It may have at most {MOST_BASE_IMAGES} images.");
            return Err(wrong("base_images", &why));
        }
        let mut registries = BTreeMap::new();
        for Self { image, connection_id } in all {
            let fits =
                |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-/:[]".contains(c);
            let last = image.rsplit('/').next().unwrap_or_default();
            if last.is_empty() || last.contains(':') || !image.chars().all(fits) {
                let why = format!(
                    "Write \"{image}\" in small letters and without a version, such as \
                     ghcr.io/acme/base."
                );
                return Err(wrong("base_images", &why));
            }
            let registry = registry_of(image);
            let first = registries.entry(registry).or_insert(connection_id);
            if *first != connection_id {
                let why = "Images from the same registry must use the same connection.";
                return Err(wrong("base_images", why));
            }
        }
        Ok(())
    }

    /// Whether they use connections of this team to registries.
    pub(crate) async fn check_connections(all: &[Self], tx: &WriteTx, team_id: &str) -> Result<()> {
        for base in all {
            if find_in_team(&**tx, team_id, &base.connection_id).await?.kind
                != ConnectionKind::Registry
            {
                return Err(wrong("base_images", "The connection is not to an image registry."));
            }
        }
        Ok(())
    }

    /// Whoever writes a Dockerfile can read the images it uses, so a person who names one that is
    /// not there `now` must be allowed to use the connection.
    pub(crate) fn needs(all: &[Self], now: &[Self], team_id: &str) -> Vec<(String, Target)> {
        let new = all.iter().filter(|base| !now.contains(base));
        let need =
            |base: &Self| ("connections.read".to_owned(), target_of(team_id, &base.connection_id));
        new.map(need).collect()
    }
}

impl PrivateSubmodule {
    fn check(all: &[Self]) -> Result<()> {
        if all.len() > MOST_SUBMODULES {
            let why = format!("It may have at most {MOST_SUBMODULES} repositories.");
            return Err(wrong("submodules", &why));
        }
        for Self { repo, .. } in all {
            // Only the host itself knows its names. Some hold spaces.
            let odd = repo.trim() != repo || repo.chars().any(char::is_control);
            if repo.is_empty() || repo.starts_with('-') || repo.contains(':') || odd {
                let why = "Write the name of each repository as its Git host does, such as \
                           acme/lib, and not its address.";
                return Err(wrong("submodules", why));
            }
        }
        Ok(())
    }

    /// Whether they use connections of this team to Git hosts.
    pub(super) async fn check_connections(all: &[Self], tx: &WriteTx, team_id: &str) -> Result<()> {
        for named in all {
            if find_in_team(&**tx, team_id, &named.connection_id).await?.kind != ConnectionKind::Git
            {
                return Err(wrong("submodules", "The connection is not to a Git host."));
            }
        }
        Ok(())
    }

    /// What it takes to name those of an app again, for a copy.
    pub(crate) fn of_copy(settings: &Value, team_id: &str) -> Vec<(String, Target)> {
        let ids = settings["submodules"].as_array().into_iter().flatten();
        let ids = ids.filter_map(|named| named["connection_id"].as_str());
        ids.map(|id| ("connections.read".to_owned(), target_of(team_id, id))).collect()
    }

    /// Whoever writes the app's code can read them, so a person who names one that is not there
    /// `now` must be allowed to use the connection.
    pub(super) fn needs(all: &[Self], now: &[Self], team_id: &str) -> Vec<(String, Target)> {
        let new = all.iter().filter(|named| !now.contains(named));
        let need = |named: &Self| {
            ("connections.read".to_owned(), target_of(team_id, &named.connection_id))
        };
        new.map(need).collect()
    }
}

/// How many copies saved settings ask for at least, on each server of the app.
pub fn copies(settings: &Value) -> u16 {
    let copies = settings["copies"].as_u64().and_then(|copies| copies.try_into().ok());
    copies.unwrap_or(1).clamp(1, MOST_COPIES)
}

/// Whether nothing of an app runs but its scheduled jobs.
pub fn only_jobs(settings: &Value) -> bool {
    settings["only_jobs"] == true
}

/// Whether pushes start nothing, and only a person or the API deploys it.
pub fn is_by_hand(service: &services::Model) -> bool {
    service.kind == ServiceKind::App && service.settings.0["deploy_by_hand"] == true
}

/// How many there can be while the app is busy.
pub fn most_copies(settings: &Value) -> u16 {
    let most = settings["most_copies"].as_u64().and_then(|most| most.try_into().ok());
    most.unwrap_or(1).clamp(copies(settings), MOST_COPIES)
}

fn wrong(name: &str, why: &str) -> Error {
    Error::invalid(name, format!("The setting {name} cannot be used. {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_server_builds_in_every_way() {
        for method in ["auto", "railpack", "nixpacks", "heroku", "paketo"] {
            let all = json!({ "build": { "method": method }, "build_on": "build_server" });
            assert_eq!(AppSettings::read(&all).unwrap().build_on, BuildPlace::BuildServer);
        }
    }

    #[test]
    fn https_inside_is_only_for_one_copy_of_a_program() {
        let with = |more: Value| {
            let mut all = json!({ "https_inside": true });
            all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            AppSettings::read(&all)
        };
        assert!(with(json!({})).unwrap().https_inside);
        assert!(with(json!({ "copies": 2 })).is_err());
        assert!(with(json!({ "most_copies": 2 })).is_err());
        assert!(with(json!({ "output_dir": "dist" })).is_err());
        // Apps from before keep the settings that they have.
        assert!(!AppSettings::default().shown().to_string().contains("https_inside"));
    }

    #[test]
    fn nixpacks_and_buildpacks_build_only_on_the_server() {
        for method in ["nixpacks", "heroku", "paketo"] {
            let on = |place| {
                AppSettings::read(&json!({ "build": { "method": method }, "build_on": place }))
            };
            assert!(on("server").is_ok(), "{method}");
            assert!(on("github").unwrap_err().public_message().contains("only on this server"));
        }
        assert!(AppSettings::read(&json!({ "build_on": "github" })).is_ok());
    }

    #[test]
    fn arguments_are_split_like_in_a_shell() {
        let read = |all: Value| AppSettings::read(&all);
        let fine = read(json!({ "start_arguments": "tunnel run --name 'a b' \"\" $A" })).unwrap();
        assert_eq!(fine.arguments().unwrap(), ["tunnel", "run", "--name", "a b", "", "$A"]);
        assert_eq!(AppSettings::default().arguments(), None);
        for wrong in [" ", "it's"] {
            assert!(read(json!({ "start_arguments": wrong })).is_err(), "{wrong}");
        }
        assert!(read(json!({ "start_arguments": "a", "start_command": "b" })).is_err());
    }

    #[test]
    fn grpc_is_off_at_first_and_has_one_copy() {
        let read = |all: Value| AppSettings::read(&all);
        assert!(!read(json!({})).unwrap().grpc);
        assert_eq!(json!(AppSettings::default()).get("grpc"), None);
        assert!(read(json!({ "grpc": true })).unwrap().grpc);
        for more in
            [json!({ "copies": 2 }), json!({ "most_copies": 3 }), json!({ "https_inside": true })]
        {
            let mut all = more;
            all["grpc"] = json!(true);
            assert!(read(all.clone()).is_err(), "{all}");
        }
    }

    #[test]
    fn a_stage_is_one_plain_name() {
        let read = |stage: Value| {
            let build = json!({ "method": "dockerfile", "path": "Dockerfile", "stage": stage });
            AppSettings::read(&json!({ "build": build }))
        };
        for fine in [json!("web"), json!("web-1.2_x"), json!("0"), json!(null)] {
            assert!(read(fine.clone()).is_ok(), "{fine}");
        }
        for wrong in ["", " ", "-web", "a b", "a\nb", "$(id)"] {
            assert!(read(json!(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_commands_of_a_build_fit_the_way_to_build() {
        let read = |name: &str, value: &str, method: &str| {
            AppSettings::read(&json!({ name: value, "build": { "method": method } }))
        };
        for name in ["install_command", "build_command", "output_dir"] {
            for method in ["auto", "railpack", "nixpacks"] {
                assert!(read(name, "dist", method).is_ok(), "{name} {method}");
            }
            for (value, method) in [(" ", "auto"), ("a\nb", "auto"), ("dist", "heroku")] {
                let error = read(name, value, method).unwrap_err();
                assert!(error.public_message().contains(name), "{error}");
            }
        }
        for dir in ["../other", ".", "/", "./."] {
            assert!(read("output_dir", dir, "auto").is_err(), "{dir}");
        }
    }
}
