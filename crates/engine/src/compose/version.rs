//! A saved version, ready to be read.

use std::collections::BTreeMap;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_actions::areas::{
    compose::{Content, MOST_FILLED_IN, Project, StackSettings, read_env_file},
    deploys::open_env,
    services::Found,
};
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_db::entities::deploys;

use crate::{
    Engine,
    deploy::{renew, values},
};

pub(super) struct Version {
    /// Of its deploy.
    pub id: String,
    pub settings: StackSettings,
    /// Those of the version that the project may still use.
    pub registries: Vec<String>,
    pub project: Project,
    /// The files of the project's folder, by path.
    pub files: BTreeMap<String, Vec<u8>>,
    /// When a person last restarted the project. Not part of what was saved with the version.
    pub restarted_at: Option<i64>,
    /// The values for `${NAME}`.
    pub env: BTreeMap<String, Secret>,
}

impl Version {
    /// The same as `open`, for a version that ran before and starts again.
    pub async fn open_again(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<Self> {
        Self::open(engine, found, &renew(engine, found, row).await?)
    }

    pub fn open(engine: &Engine, found: &Found, row: &deploys::Model) -> Result<Self> {
        let settings = StackSettings::read(&row.settings.0)?;
        let content = settings.open(&engine.cx, &found.service.id)?;
        let env = values(&open_env(&engine.cx, row)?);
        let now = StackSettings::read(&found.service.settings.0)?;
        let mut version = Self::read(&row.id, settings, &content, env)?;
        version.restarted_at = now.restarted_at;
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
        let mut env = files
            .get(".env")
            .map(|bytes| read_env_file(&String::from_utf8_lossy(bytes)))
            .unwrap_or_default();
        env.extend(own);
        let get = |name: &str| env.get(name).map(|value| value.expose().to_owned());
        let project = Project::read(content.compose.expose(), &get)?;
        for (path, text) in &project.files {
            files.insert(path.clone(), text.expose().as_bytes().to_vec());
        }
        let registries = settings.registries.clone();
        let id = id.to_owned();
        Ok(Self { id, settings, registries, project, files, env, restarted_at: None })
    }

    /// What `env_file` gives a service.
    pub fn env_of(&self, service: &str) -> Result<BTreeMap<String, Secret>> {
        let mut all = BTreeMap::new();
        let Some(service) = self.project.services.get(service) else { return Ok(all) };
        for file in &service.env_files {
            match self.files.get(&file.path) {
                // These are the env vars of the project here.
                _ if file.path == ".env" => all.extend(self.env.clone()),
                Some(bytes) => all.extend(read_env_file(&String::from_utf8_lossy(bytes))),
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
