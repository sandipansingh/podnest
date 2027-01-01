//! Turns an app's source code into an image on the server.
//!
//! `fetch` gets one commit. `build` finds out how to build it, and runs the build in BuildKit,
//! which has a container with a memory limit of its own and sleeps when nobody builds.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock},
    time::Duration,
};

use bollard::Docker;
use podnest_core::{Error, LogLine, Result, Secret};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{buildpacks, deploy::facts, host::Host};
pub(crate) use buildkit::Work;
use buildkit::{BuildKit, OneBuild};
pub(crate) use output::{BuildLog, port_of};

pub(crate) use access::hidden;

mod access;
mod buildkit;
mod dockerfile;
mod gate;
mod lfs;
pub(crate) mod output;
mod private;
mod railpack;
mod source;
mod ssh;
mod static_site;
mod upload;

pub use access::Access;
pub(crate) use buildkit::IMAGE as BUILDKIT_IMAGE;
pub use source::{
    Commit, Heads, Repository, commits, common, differ, fetch, fetch_with, heads, history, is_on,
    newest, says, says_skip, tags,
};
pub(crate) use source::{file, folder};
pub use ssh::{SshKey, host_key};
pub(crate) use static_site::{
    DOCKERFILE as STATIC_DOCKERFILE, built_caddyfile, caddyfile as static_caddyfile,
};
pub use upload::{LARGEST_UPLOAD, unpack};

/// How long BuildKit stays awake after the last build.
pub const IDLE: Duration = Duration::from_secs(60);

pub(crate) const CONTAINER: &str = "podnest-buildkit";
/// Linux takes at most 128 KB in one environment variable, name included.
const LONGEST_VALUE: usize = 100 * 1024;

pub enum Method {
    /// The repo's `Dockerfile` if there is one, otherwise Railpack.
    Auto,
    Dockerfile {
        path: String,
        /// The stage to stop at, or else the last one.
        stage: Option<String>,
    },
    /// A Dockerfile that is not in the app's folder, by its text.
    Written {
        text: String,
        /// What is in the `.dockerignore` of its own, if it has one.
        ignore: Option<String>,
        stage: Option<String>,
    },
    /// Serves a folder of finished files.
    Static {
        dir: String,
        /// Shows `index.html` for every address without a file.
        single_page: bool,
    },
    Railpack,
    Nixpacks,
    /// Cloud Native Buildpacks of Heroku.
    Heroku,
    /// Cloud Native Buildpacks of Paketo.
    Paketo,
}

/// The env var with the folder that a build with Nixpacks leaves its finished files in. Only when
/// it is among the `facts`: Nixpacks itself serves such a folder for Vite and nothing else.
pub(crate) const OUTPUT_DIR: &str = "PODNEST_OUTPUT_DIR";

pub struct BuildRequest {
    pub source: PathBuf,
    /// The app's folder inside `source`. Empty means all of it. Other paths start from here.
    pub root_dir: String,
    pub method: Method,
    /// The arguments of a Dockerfile.
    pub args: BTreeMap<String, String>,
    /// Reaches the build as secrets. A Dockerfile gets only those it asks for.
    pub env: BTreeMap<String, Secret>,
    /// The names in `env` that the person did not mark as secret. A Dockerfile gets those it names
    /// in an `ARG`. `None` if it can only get `args`.
    pub open: Option<BTreeSet<String>>,
    /// Those in `env` that are not secret and come from Podnest. A Dockerfile can also ask for them
    /// as arguments.
    pub facts: BTreeMap<String, String>,
    /// Makes everything again, also the cache folders. Later builds use what this one makes.
    pub no_cache: bool,
    /// For downloading one private image. The steps of the build cannot see it.
    pub login: Option<Access>,
    /// The private images that a Dockerfile may use. The steps of the build cannot see the logins.
    pub bases: Vec<Access>,
    /// The name and tag of the new image.
    pub image: String,
    /// Builds that run at the same time share the sum of their limits.
    pub memory_mb: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub image_id: String,
    /// The port the image says it listens on: its `PORT`, or else its only `EXPOSE`.
    pub port: Option<u16>,
    /// What was sent to Docker. Layers that came compressed are counted compressed.
    pub size_bytes: u64,
}

pub type LogSender = tokio::sync::mpsc::Sender<LogLine>;

/// Builds an image with the server's one BuildKit and loads it into `host`.
///
/// `Error::Invalid` with the field `build` holds the reason a person should see. Triggering `stop`
/// ends the build with `Error::Conflict`.
pub async fn build(
    host: &dyn Host,
    req: &BuildRequest,
    log: LogSender,
    stop: CancellationToken,
) -> Result<Built> {
    builder()?.build(host, req, log, stop).await
}

/// Puts BuildKit to sleep if a crash left it running. `engine` calls this when it starts.
pub async fn stop_leftovers() -> Result<()> {
    builder()?.stop_leftovers().await
}

fn builder() -> Result<&'static Builder> {
    static BUILDER: OnceLock<Builder> = OnceLock::new();
    if let Some(builder) = BUILDER.get() {
        return Ok(builder);
    }
    let builder = Builder::new(CONTAINER, IDLE)?;
    Ok(BUILDER.get_or_init(|| builder))
}

/// One BuildKit container and what is needed to use it. Everything but tests uses `build`.
pub struct Builder {
    kit: BuildKit,
    /// Railpack's program and its BuildKit frontend are the same image, so they always match.
    /// `PODNEST_RAILPACK_IMAGE` replaces it, for servers that must use a mirror.
    pub railpack_image: String,
    pub heroku: buildpacks::Images,
    pub paketo: buildpacks::Images,
    /// For each app, a fingerprint of the values it was last built with.
    last_values: Mutex<HashMap<String, String>>,
    /// Only for tests, whose private registry must be where a builder for one build reaches it.
    /// Gets the name of its container.
    #[doc(hidden)]
    pub awake: OnceLock<Awake>,
}

type Awake = Box<dyn Fn(&str) + Send + Sync>;

/// What BuildKit has to do, worked out by one of the methods.
pub(crate) struct Recipe {
    /// The folder that is sent to BuildKit.
    pub context: PathBuf,
    /// Files written by Podnest. They are kept apart from the app's own.
    pub extra: Vec<(String, Vec<u8>)>,
    /// Arguments for `buildctl build`. The work folder is the current folder, with the context in
    /// `app` and the extra files in `extra`.
    pub args: Vec<String>,
    /// Whether it is a Dockerfile that uses secrets. Railpack handles changed values itself.
    pub asks_for_secrets: bool,
}

impl Builder {
    /// `name` is the name of the container and of the volume with its cache.
    pub fn new(name: &str, idle: Duration) -> Result<Self> {
        Ok(Self {
            kit: BuildKit::new(name, idle)?,
            railpack_image: std::env::var("PODNEST_RAILPACK_IMAGE")
                .ok()
                .filter(|image| !image.is_empty())
                .unwrap_or_else(|| railpack::IMAGE.into()),
            heroku: buildpacks::Images::heroku(),
            paketo: buildpacks::Images::paketo(),
            last_values: Mutex::default(),
            awake: OnceLock::new(),
        })
    }

    /// The same builder in the Docker of another server.
    pub(crate) fn away(&self, docker: Docker, name: &str) -> Self {
        Self {
            kit: BuildKit::away(docker, name, IDLE),
            railpack_image: self.railpack_image.clone(),
            heroku: self.heroku.clone(),
            paketo: self.paketo.clone(),
            last_values: Mutex::default(),
            awake: OnceLock::new(),
        }
    }

    pub async fn stop_leftovers(&self) -> Result<()> {
        self.kit.stop_leftovers().await
    }

    /// Deletes what BuildKit keeps to make the next builds quick, except what a running build uses.
    pub async fn clear_cache(&self) -> Result<()> {
        self.kit.clear_cache(&self.railpack_image).await
    }

    pub async fn build(
        &self,
        host: &dyn Host,
        req: &BuildRequest,
        log: LogSender,
        stop: CancellationToken,
    ) -> Result<Built> {
        check(req)?;
        let root = source::folder(&req.source, &req.root_dir)?;
        let has_dockerfile = builds_dockerfile(&req.method, &root);
        if !req.bases.is_empty() && !has_dockerfile {
            return Err(failed(
                "The app's settings name private base images, but it is not built from a \
                 Dockerfile. Take them out, or build it from a Dockerfile.",
            ));
        }
        host.disk().await?.check_room_for_build()?;
        let mut hidden = req.env.clone();
        hidden.retain(|name, _| !req.facts.contains_key(name));
        let of_login =
            req.login.iter().chain(&req.bases).flat_map(|access| access::secrets(&access.login));
        // An env var cannot have such a name.
        hidden.extend(of_login.enumerate().map(|(index, secret)| (format!("={index}"), secret)));
        let log = BuildLog::new(log, &hidden);
        let mut one = None;
        if !req.bases.is_empty() {
            log.say("With private base images, a build starts without a cache").await;
            one = Some(self.kit.for_one_build());
        }
        let work = one.as_ref().and_then(OneBuild::work).unwrap_or_else(|| self.kit.work());
        let result = tokio::select! {
            biased;
            _ = stop.cancelled() => Err(Error::conflict("The build was stopped.")),
            result = self.run(host, req, &root, &work, &log) => result,
        };
        work.finish().await;
        if let Some(one) = one {
            // The deploy need not wait for it.
            tokio::spawn(one.delete());
        }
        result
    }

    async fn run(
        &self,
        host: &dyn Host,
        req: &BuildRequest,
        root: &Path,
        work: &buildkit::Work,
        log: &BuildLog,
    ) -> Result<Built> {
        // Worked out first, so that a wrong path is reported before anything is started.
        let recipe = match &req.method {
            Method::Dockerfile { path, stage } => {
                Some(dockerfile::recipe(root, path, stage.as_deref())?)
            }
            Method::Written { text, ignore, stage } => {
                Some(dockerfile::written(root, text, ignore.as_deref(), stage.as_deref()))
            }
            Method::Auto if root.join(dockerfile::DEFAULT).exists() => {
                Some(dockerfile::recipe(root, dockerfile::DEFAULT, None)?)
            }
            Method::Static { dir, single_page } => {
                Some(static_site::recipe(root, dir, *single_page)?)
            }
            _ => None,
        };
        log.say("Preparing the build").await;
        let key = work.start(req.memory_mb, &self.railpack_image).await?;
        if let (false, Some(awake)) = (req.bases.is_empty(), self.awake.get()) {
            awake(work.container());
        }
        let mut caches = cache_name(&key, req.app());
        let fresh = work.fresh(&caches, req.no_cache).await?;
        if !fresh.is_empty() {
            caches = cache_name(&caches, &fresh);
        }
        if req.no_cache {
            log.say("This build does not use the cache").await;
        }
        let mut recipe = match recipe {
            Some(recipe) => recipe,
            None => self.look(req, root, &caches, work, log).await?,
        };
        // Cache folders, such as npm's, are never shared between apps.
        let app = req.app();
        let mut args = req.facts.clone();
        let file = match &req.method {
            Method::Dockerfile { path, .. } => Some(&**path),
            Method::Auto if root.join(dockerfile::DEFAULT).exists() => Some(dockerfile::DEFAULT),
            _ => None,
        };
        if let (Some(file), Some(open)) = (file, &req.open) {
            let (given, secret) = dockerfile::values(root, file, &req.env, open)?;
            args.extend(given);
            for name in secret {
                log.say(&format!(
                    "The Dockerfile has \"ARG {name}\", but {name} is a secret, so it gets no value \
                     there. Mark it as not secret, or read it in a step with RUN \
                     --mount=type=secret,id={name},env={name}"
                ))
                .await;
            }
        }
        args.extend(req.args.clone());
        recipe.args.extend(build_args(&caches, &args)?);

        // BuildKit does not notice when only a secret's value changed, and would reuse a layer made
        // with the old one. The values are remembered only after a build that worked, because one
        // that failed can leave layers of either kind.
        let values = req.fingerprint();
        let same = self.last_values().remove(app).is_some_and(|last| last == values);
        if recipe.asks_for_secrets && !same {
            recipe.args.push("--no-cache".into());
        }
        let built = work.solve(host, req, &recipe, log).await?;
        self.last_values().insert(app.to_owned(), values);
        Ok(built)
    }

    /// The methods that have to look at the code first, which happens in containers.
    async fn look(
        &self,
        req: &BuildRequest,
        root: &Path,
        caches: &str,
        work: &Work,
        log: &BuildLog,
    ) -> Result<Recipe> {
        let images = match &req.method {
            Method::Heroku => &self.heroku,
            Method::Paketo => &self.paketo,
            Method::Nixpacks => return buildpacks::nixpacks(work, root, req, caches, log).await,
            _ => {
                return railpack::recipe(work, &self.railpack_image, root, req, caches, log).await;
            }
        };
        let recipe = buildpacks::recipe(work, images, root, req, caches, log).await;
        recipe.map_err(|error| buildpacks::explain(images, error))
    }

    fn last_values(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.last_values.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Whether the code in this folder is built from a Dockerfile.
pub(crate) fn builds_dockerfile(method: &Method, folder: &Path) -> bool {
    match method {
        Method::Dockerfile { .. } | Method::Written { .. } => true,
        Method::Auto => folder.join(dockerfile::DEFAULT).exists(),
        Method::Static { .. }
        | Method::Railpack
        | Method::Nixpacks
        | Method::Heroku
        | Method::Paketo => false,
    }
}

/// An argument for BuildKit itself could open the cache of another app, so apps cannot give one.
fn build_args(caches: &str, args: &BTreeMap<String, String>) -> Result<Vec<String>> {
    if let Some(name) = args.keys().find(|n| n.to_ascii_uppercase().starts_with("BUILDKIT_")) {
        return Err(Error::invalid("args", format!("A build cannot have the argument {name}.")));
    }
    let own = ("BUILDKIT_CACHE_MOUNT_NS", caches);
    let args = args.iter().map(|(name, value)| (&**name, &**value)).chain([own]);
    Ok(args.map(|(name, value)| format!("--opt=build-arg:{name}={value}")).collect())
}

impl BuildRequest {
    /// The same for every build of one app, and for no other app.
    fn app(&self) -> &str {
        self.image.rsplit_once(':').map_or(self.image.as_str(), |(name, _)| name)
    }

    /// Changes when a value changes, so that no step made with the old one is used again. New code
    /// mostly has a new commit, and must not lose the steps before it, so that one does not count.
    fn fingerprint(&self) -> String {
        let new_each_time = |name: &str| {
            [facts::COMMIT, facts::BRANCH].contains(&name) && self.facts.contains_key(name)
        };
        fingerprint(self.env.iter().filter(|(name, _)| !new_each_time(name)))
    }

    /// The same for steps that also have to run again when the app got new cache folders. It does
    /// not give their names away.
    pub(crate) fn values(&self, caches: &str) -> String {
        hash([&*self.fingerprint(), caches])
    }
}

fn check(req: &BuildRequest) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-/:".contains(c);
    if req.image.is_empty() || !req.image.chars().all(plain) {
        return Err(Error::invalid("image", "The image name is not valid."));
    }
    if req.memory_mb < 64 {
        return Err(Error::invalid("memory_mb", "A build needs at least 64 MB of memory."));
    }
    check_env(&req.env)
}

/// Whether a build can take these env vars.
pub(crate) fn check_env<'a>(env: impl IntoIterator<Item = (&'a String, &'a Secret)>) -> Result<()> {
    for (name, value) in env {
        let plain = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
        if name.is_empty() || !name.chars().all(plain) {
            return Err(Error::invalid(
                "env",
                "The name of a variable may only have letters, digits, \"_\", \".\" and \"-\".",
            ));
        }
        if value.expose().len() > LONGEST_VALUE || value.expose().contains('\0') {
            return Err(Error::invalid(
                "env",
                format!(
                    "The value of {name} cannot be used in a build. It may have up to 100 KB of text."
                ),
            ));
        }
    }
    Ok(())
}

/// The start of the names of an app's cache folders. Whoever knows the full name of a cache folder
/// can use it, so nobody can work out that of another app.
fn cache_name(key: &str, app: &str) -> String {
    hash([key, app])
}

/// Changes when any value changes, and does not give the values away.
fn fingerprint<'a>(env: impl Iterator<Item = (&'a String, &'a Secret)>) -> String {
    // New for each start, so that nobody can find a short value by trying them all.
    static SALT: OnceLock<String> = OnceLock::new();
    let salt = SALT.get_or_init(|| podnest_core::new_id("salt"));
    let values = env.flat_map(|(name, value)| [name.as_str(), value.expose()]);
    hash(std::iter::once(salt.as_str()).chain(values))
}

fn hash<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The field of the error when a registry allows no more downloads.
pub(crate) const LIMIT: &str = "registry_limit";

/// An error that the person who started the build should read.
pub(crate) fn failed(message: impl Into<String>) -> Error {
    Error::invalid("build", message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argument_never_reaches_another_cache() {
        let args =
            |name: &str| build_args("podnest-app/svc_1", &[(name.into(), "x".into())].into());
        let fine = args("WORD").unwrap();
        assert_eq!(fine[0], "--opt=build-arg:WORD=x");
        assert!(fine[1].ends_with("BUILDKIT_CACHE_MOUNT_NS=podnest-app/svc_1"));
        for name in ["BUILDKIT_CACHE_MOUNT_NS", "BUILDKIT_SYNTAX", "buildkit_x"] {
            assert_eq!(args(name).unwrap_err().code(), "invalid");
        }
    }

    #[test]
    fn a_new_commit_alone_changes_no_value() {
        let with = |url: &str, commit: &str, is_fact: bool| {
            let env = [(facts::URL, url), (facts::COMMIT, commit)];
            BuildRequest {
                source: PathBuf::new(),
                root_dir: String::new(),
                method: Method::Auto,
                args: BTreeMap::new(),
                env: env.map(|(name, value)| (name.to_owned(), value.into())).into(),
                open: None,
                facts: env
                    .into_iter()
                    .filter(|_| is_fact)
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect(),
                no_cache: false,
                login: None,
                bases: vec![],
                image: "podnest-app/svc_1:dep_1".into(),
                memory_mb: 512,
            }
            .fingerprint()
        };
        assert_eq!(with("a", "1", true), with("a", "2", true));
        assert_ne!(with("a", "1", true), with("b", "1", true));
        // A person's own value under that name is one like all others.
        assert_ne!(with("a", "1", false), with("a", "2", false));
    }
}
