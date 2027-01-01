//! A saved version, ready to be read.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_actions::areas::{
    compose::{
        Content, MOST_FILLED_IN, Project, Service, StackSettings, original, read_env_file,
        read_old_env_file,
    },
    deploys::{DeployEnv, Hidden, open_env},
    services::Found,
};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::entities::deploys;

use super::prepare::own_image;
use crate::{
    Engine,
    deploy::{newer_env, save_newer, values},
};

pub(crate) struct Version {
    /// Of its deploy.
    pub id: String,
    pub settings: StackSettings,
    /// Those of the version that the project may still use.
    pub registries: Vec<String>,
    pub project: Project,
    /// The files of the project's folder, by path.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Those that were pasted, without values filled in. An env file does that itself.
    pub(super) pasted: BTreeMap<String, Secret>,
    /// When a person last restarted the project. Not part of what was saved with the version.
    pub restarted_at: Option<i64>,
    /// The same for one of its services.
    pub parts_restarted_at: BTreeMap<String, i64>,
    /// The values for `${NAME}`.
    pub env: BTreeMap<String, Secret>,
    /// Those in `env` that come from Podnest. No container or build gets them without naming them.
    pub facts: BTreeMap<String, String>,
}

impl Version {
    /// The same as `open`, for the live version that starts again. If it cannot start with the new
    /// address of a database, it starts as it was: a project must not stay offline for that.
    pub async fn open_again(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<Self> {
        match renew(engine, found, row).await {
            Ok(row) => Self::open(engine, found, &row),
            Err(error) => {
                tracing::warn!("{} starts with its old env vars: {error}", row.id);
                Self::open(engine, found, row)
            }
        }
    }

    pub fn open(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<Self> {
        Self::open_with(engine, found, row, &open_env(&engine.cx, row)?)
    }

    fn open_with(
        engine: &Engine,
        found: &Found,
        row: &deploys::Model,
        env: &DeployEnv,
    ) -> Result<Self> {
        let settings = StackSettings::read(&row.settings.0)?;
        let content = settings.open(&engine.cx, &found.service.id)?;
        let env = values(env);
        let now = StackSettings::read(&found.service.settings.0)?;
        let mut version = Self::read(&row.id, settings, &content, env)?;
        version.restarted_at = now.restarted_at;
        version.parts_restarted_at = now.parts_restarted_at;
        version.registries.retain(|id| now.registries.contains(id));
        Ok(version)
    }

    pub fn read(
        id: &str,
        settings: StackSettings,
        content: &Content,
        own: BTreeMap<String, Secret>,
    ) -> Result<Self> {
        let mut files = BTreeMap::new();
        for (path, text) in &content.raw {
            files.insert(path.clone(), BASE64_STANDARD.decode(text.expose()).internal()?);
        }
        let mut left = MOST_FILLED_IN;
        for (path, text) in &content.files {
            files.insert(path.clone(), fill_known(text.expose(), &own, &mut left)?.into_bytes());
        }
        // Like in Docker Compose, this file next to it has values too. The person's own win.
        let mut pasted = content.files.clone();
        pasted.retain(|_, _| settings.fills_env_files);
        let env = env_text(&pasted, &files, ".env");
        let secret = |(name, value): (&String, &String)| (name.clone(), Secret::from(&**value));
        let mut known: BTreeMap<String, Secret> = settings.facts.iter().map(secret).collect();
        known.extend(own.clone());
        let env = env.map(|text| settings.read_env_file(&text, &known)).transpose()?;
        let mut env = env.unwrap_or_default();
        env.extend(own);
        let mut facts = settings.facts.clone();
        facts.retain(|name, _| !env.contains_key(name));
        env.extend(facts.iter().map(secret));
        let get = |name: &str| {
            let value = env.get(name).filter(|_| settings.reads(name));
            value.map(|value| value.expose().to_owned())
        };
        let mut project = Project::read(content.compose.expose(), &get)?;
        project.run_once(&settings.run_once);
        if !settings.own_volumes {
            project.share_volumes();
        }
        project.add_copies(&settings.copies);
        for (path, text) in &project.files {
            files.insert(path.clone(), text.expose().as_bytes().to_vec());
        }
        let registries = settings.registries.clone();
        let id = id.to_owned();
        let parts_restarted_at = BTreeMap::new();
        Ok(Self {
            id,
            settings,
            registries,
            project,
            files,
            pasted,
            env,
            facts,
            restarted_at: None,
            parts_restarted_at,
        })
    }

    /// The image that a service runs, by the name that only this version uses.
    pub fn image_of(&self, service_id: &str, name: &str) -> Result<String> {
        let is_built = |service: &Service| service.build.is_some();
        let service = self.project.services.get(name);
        if service.is_some_and(is_built) || self.project.built_by(name).is_some() {
            let image = self.settings.images.get(original(name)).cloned();
            return image.ok_or_else(|| {
                Error::conflict(
                    "This version is not on the server any more. Please deploy it again.",
                )
            });
        }
        // `run::apply` downloads it again if it was removed.
        Ok(own_image(service_id, &self.id, original(name)))
    }

    /// The names in its env files whose values are not as they are written there, and were so in
    /// versions from before they were filled in.
    pub fn newly_filled(&self) -> BTreeSet<String> {
        let files = self.project.services.values().flat_map(|service| &service.env_files);
        let paths: BTreeSet<_> = files.map(|file| file.path.as_str()).chain([".env"]).collect();
        let mut names = BTreeSet::new();
        for path in paths {
            let Some(text) = env_text(&self.pasted, &self.files, path) else { continue };
            let before = read_old_env_file(&text);
            let now = read_env_file(&text, &self.env).unwrap_or_default();
            let same = |name: &String, value: &Secret| {
                before.get(name).is_some_and(|before| before.expose() == value.expose())
            };
            names.extend(now.into_iter().filter(|(name, value)| !same(name, value)).map(|n| n.0));
        }
        names
    }

    /// What `env_file` gives a service.
    pub fn env_of(&self, service: &str) -> Result<BTreeMap<String, Secret>> {
        let mut all = BTreeMap::new();
        let Some(service) = self.project.services.get(service) else { return Ok(all) };
        for file in &service.env_files {
            match env_text(&self.pasted, &self.files, &file.path) {
                // These are the env vars of the project here.
                _ if file.path == ".env" => {
                    all.extend(self.env.clone());
                    all.retain(|name, _| !self.facts.contains_key(name));
                }
                Some(text) => all.extend(self.settings.read_env_file(&text, &self.env)?),
                None if !file.required => {}
                None => {
                    let message = format!("The file {} of env_file is missing.", file.path);
                    return Err(Error::invalid("compose", message));
                }
            }
        }
        all.extend(service.env.clone());
        Ok(all)
    }
}

fn env_text<'a>(
    pasted: &'a BTreeMap<String, Secret>,
    files: &'a BTreeMap<String, Vec<u8>>,
    path: &str,
) -> Option<Cow<'a, str>> {
    let pasted = pasted.get(path).map(|text| text.expose().into());
    pasted.or_else(|| files.get(path).map(|bytes| String::from_utf8_lossy(bytes)))
}

/// A version that ran before, with the addresses that its databases have now. Its file can use them
/// anywhere, so it must still be right with them, and ask for no more than its deploy did: that was
/// checked against the limits of the team. Nothing is saved otherwise.
pub(super) async fn renew(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
) -> Result<deploys::Model> {
    let Some(env) = newer_env(engine, found, row).await? else { return Ok(row.clone()) };
    let checked = Version::open_with(engine, found, row, &env).and_then(|version| {
        let mut now = version.settings.clone();
        now.count(Some(&version.project));
        if now.is_more_than(&version.settings) {
            return Err(Error::conflict(
                "With the new address of its database, this version would use more memory or \
                 processor than before. Deploy it again.",
            ));
        }
        Ok(())
    });
    match checked {
        Ok(()) => save_newer(engine, row, &env).await,
        Err(Error::Internal(cause)) => Err(Error::Internal(cause)),
        // It can name the part of the file that is wrong, and the password stands there.
        Err(error) => {
            let hidden = Hidden::new(values(&env).into_values());
            Err(Error::conflict(hidden.hide(&error.public_message())))
        }
    }
}

/// Fills in `${NAME}` where the name has a value. Everything else stays, because files such as
/// nginx's have a `$` of their own. `left` is how many bytes of values may still be filled in.
fn fill_known(text: &str, env: &BTreeMap<String, Secret>, left: &mut usize) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let (before, after) = rest.split_at(at);
        out.push_str(before);
        let value = after.find('}').and_then(|end| Some((env.get(&after[2..end])?, end)));
        if let Some((value, end)) = value {
            let value = value.expose();
            *left = left.checked_sub(value.len()).ok_or_else(|| {
                let message = "The files are too large with their env vars filled in.";
                Error::invalid("files", message)
            })?;
            out.push_str(value);
            rest = &after[end + 1..];
        } else {
            out.push_str("${");
            rest = &after[2..];
        }
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_files_are_filled_in_once_and_only_in_new_versions() {
        let compose = "services: { web: { image: a, env_file: [app.env, git.env] } }";
        let mut content = Content { compose: compose.into(), ..Default::default() };
        content.files.insert("app.env".into(), "URL=db:${PASSWORD}/$NAME".into());
        content.files.insert(".env".into(), "NAME=shop-$PASSWORD".into());
        content.raw.insert("git.env".into(), BASE64_STANDARD.encode("GIT=$PASSWORD").into());
        let own = BTreeMap::from([("PASSWORD".to_owned(), Secret::from("a$b"))]);
        let of = |fills_env_files: bool| {
            let settings = StackSettings { fills_env_files, ..Default::default() };
            let version = Version::read("dep_1", settings, &content, own.clone()).unwrap();
            let env = version.env_of("web").unwrap();
            [env["URL"].expose().to_owned(), env["GIT"].expose().to_owned()]
        };
        let settings = StackSettings { fills_env_files: true, ..Default::default() };
        let version = Version::read("dep_1", settings, &content, own.clone()).unwrap();
        assert_eq!(version.newly_filled().into_iter().collect::<Vec<_>>(), ["GIT", "NAME", "URL"]);
        assert_eq!(of(true), ["db:a$b/shop-a$b", "a$b"]);
        // A running database must not get another password.
        assert_eq!(of(false), ["db:a$b/$NAME", "$PASSWORD"]);
    }

    #[test]
    fn what_podnest_tells_is_only_where_it_is_named() {
        let compose = "services:\n  web: { image: a, env_file: .env, environment: [\"V=$PODNEST_COMMIT\"] }\n  \
                       db: { image: a, env_file: [.env, app.env] }";
        let mut content = Content { compose: compose.into(), ..Default::default() };
        content.files.insert(".env".into(), "FROM=${PODNEST_BRANCH}".into());
        content.files.insert("app.env".into(), "AT=$PODNEST_URL".into());
        let fact = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let facts = [
            fact("PODNEST_COMMIT", "abc"),
            fact("PODNEST_BRANCH", "main"),
            fact("PODNEST_URL", "https://a.test"),
        ];
        let settings =
            StackSettings { facts: facts.into(), fills_env_files: true, ..Default::default() };
        let env = |service: &str, own: &[(&str, &str)]| {
            let own = own.iter().map(|(name, value)| ((*name).to_owned(), Secret::from(*value)));
            let version =
                Version::read("dep_1", settings.clone(), &content, own.collect()).unwrap();
            let env = version.env_of(service).unwrap().into_iter();
            env.map(|(name, value)| format!("{name}={}", value.expose())).collect::<Vec<_>>()
        };
        assert_eq!(env("web", &[]), ["FROM=main", "V=abc"]);
        assert_eq!(env("db", &[]), ["AT=https://a.test", "FROM=main"]);
        // The person's own goes first.
        let own = [("PODNEST_COMMIT", "mine")];
        assert_eq!(env("web", &own), ["FROM=main", "PODNEST_COMMIT=mine", "V=mine"]);
    }

    #[test]
    fn an_old_version_keeps_the_volumes_that_hold_its_data() {
        let compose = "services: { web: { image: a, volumes: ['web-data:/lib', /data] } }\n\
                       volumes: { web-data: }";
        let content = Content { compose: compose.into(), ..Default::default() };
        let volumes = |own_volumes: bool| {
            let settings = StackSettings { own_volumes, ..Default::default() };
            let version = Version::read("dep_1", settings, &content, BTreeMap::new()).unwrap();
            // So that the next version keeps them too.
            assert!(version.project.shares_volumes());
            version.project.volumes.len()
        };
        assert_eq!((volumes(false), volumes(true)), (1, 2));
    }

    #[test]
    fn a_version_from_before_profiles_runs_what_it_always_ran() {
        let compose = "services: { web: { image: a }, mail: { image: b, profiles: [dev] } }";
        let content = Content { compose: compose.into(), ..Default::default() };
        let own = BTreeMap::from([("COMPOSE_PROFILES".to_owned(), Secret::from("dev"))]);
        let services = |reads_profiles: bool| {
            let settings = StackSettings { reads_profiles, ..Default::default() };
            let version = Version::read("dep_1", settings, &content, own.clone()).unwrap();
            version.project.services.into_keys().collect::<Vec<_>>()
        };
        assert_eq!(services(false), ["web"]);
        assert_eq!(services(true), ["mail", "web"]);
    }

    #[test]
    fn only_known_names_in_braces_are_filled_in() {
        let env =
            BTreeMap::from([("A".to_owned(), Secret::from("1${B}")), ("B".into(), "2".into())]);
        let fill = |text: &str| fill_known(text, &env, &mut 100).unwrap();
        assert_eq!(fill("a ${A}${B} $A ${C} ${A"), "a 1${B}2 $A ${C} ${A");
        assert_eq!(fill("${${A}"), "${1${B}");
        assert_eq!(fill("é${B}é"), "é2é");
        // The limit is for all files together.
        let mut left = 3;
        assert!(fill_known("${B}${B}", &env, &mut left).is_ok());
        assert!(fill_known("${B}${B}", &env, &mut left).is_err());
    }
}
