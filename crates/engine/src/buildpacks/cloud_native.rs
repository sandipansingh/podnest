//! Cloud Native Buildpacks. The usual program for them, `pack`, starts the steps of the "lifecycle"
//! in containers and puts the image together through Docker or a registry. Here the steps that look
//! at the code and build it run as they are, and a Dockerfile puts the image together.
//!
//! The rules are in <https://github.com/buildpacks/spec/blob/main/platform.md>.

use std::{collections::BTreeMap, path::Path};

use podnest_core::{Error, Result};

use super::{VALUES, env_line, instead, take, with_dockerfile};
use crate::build::{BuildLog, BuildRequest, Recipe, Work};

/// Two images that belong together, and are changed together.
#[derive(Clone)]
pub struct Images {
    /// The name that people know.
    pub name: &'static str,
    /// Holds the buildpacks and the lifecycle.
    pub build: String,
    /// What the finished app runs on.
    pub run: String,
}

impl Images {
    /// Version 26, from 31 December 2026.
    pub fn heroku() -> Self {
        Self {
            name: "Heroku",
            build: "heroku/builder:26@sha256:f2b39587b515d2b1b2a72766bc1a70e571fd60e7f5e5651e26f42d127e85cfe2".into(),
            run: "heroku/heroku:26@sha256:e919861d23f68abc3e1d3e0ec004f25d5dd14c3f6535a7d9ab6d73657e1f8253".into(),
        }
    }

    /// Version 0.0.256, from 31 December 2026.
    pub fn paketo() -> Self {
        Self {
            name: "Paketo",
            build: "paketobuildpacks/ubuntu-noble-builder:0.0.256@sha256:9522d4a72bd1225da45fa9c10e69dab5bea64dbad110a5894505fdd0d6b4fbc9".into(),
            run: "paketobuildpacks/ubuntu-noble-run:latest@sha256:97929cf1462dc237f9c4da641c4b4b87878263169bd19be45ab765b6c88bc535".into(),
        }
    }
}

const SCRIPT: &str = "buildpacks.sh";
/// The version of the rules between the lifecycle and whoever runs it.
const PLATFORM: &str = "0.12";

pub(crate) async fn recipe(
    work: &Work,
    images: &Images,
    root: &Path,
    req: &BuildRequest,
    caches: &str,
    log: &BuildLog,
) -> Result<Recipe> {
    let start = dockerfile(images, req.env.keys());
    let make = |end: &str| {
        let extra = vec![(SCRIPT.to_owned(), include_bytes!("buildpacks.sh").to_vec())];
        // Like `pack`, which does not look at `.dockerignore`. That one is for a Dockerfile.
        with_dockerfile(root, format!("{start}{end}"), Some(".git\n"), extra, req, caches)
    };
    // The launcher sets up the env vars of the buildpacks when the app starts. Commands that run
    // beside it, such as scheduled jobs and a person's own start command, need them as well. They
    // are known only after the build, so it is asked twice, and the second time all is there.
    let mut found = work.files(req, &make(FACTS), log).await?;
    let before = values(&take(&mut found, "before")?);
    let after = values(&take(&mut found, "after")?);
    let process = String::from_utf8_lossy(&take(&mut found, "process")?).trim().to_owned();
    let fine = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if process.is_empty() || !process.chars().all(fine) {
        return Err(Error::Internal(anyhow::anyhow!("the name of the process: {process:?}")));
    }
    let mut end = String::new();
    for (name, value) in after.iter().filter(|(name, value)| before.get(*name) != Some(*value)) {
        end.extend(env_line(name, value));
    }
    end.push_str(&format!("ENTRYPOINT [\"/cnb/process/{process}\"]\n"));
    Ok(make(&end))
}

/// Writes down the env vars without and with the launcher. What it works out from the memory of the
/// server at each start is left out, because here that would be the memory of the build.
const FACTS: &str = "\
USER 0
RUN mkdir /podnest-facts && env -0 > /podnest-facts/before \
 && find /layers -mindepth 3 -maxdepth 3 -name exec.d -exec mv {} {}.off \\; \
 && cp /layers/podnest-process /podnest-facts/process \
 && /cnb/lifecycle/launcher -- env -0 > /podnest-facts/after
FROM scratch
COPY --from=app /podnest-facts /
";

fn dockerfile<'a>(images: &Images, names: impl Iterator<Item = &'a String>) -> String {
    // The lifecycle hands these files to the buildpacks as env vars.
    let secrets: String = names
        .map(|name| format!("--mount=type=secret,id={name},target=/platform/env/{name},mode=0444 "))
        .collect();
    let Images { name, build, run } = images;
    let cache = name.to_lowercase();
    format!(
        "FROM {build} AS build
COPY --chown=$CNB_USER_ID:$CNB_GROUP_ID . /workspace
ENV CNB_PLATFORM_API={PLATFORM}
ARG {VALUES}
RUN --mount=type=bind,from=podnest,source={SCRIPT},target=/podnest/{SCRIPT} \
--mount=type=cache,id=buildpacks-{cache},target=/cache,mode=0777,sharing=locked \
{secrets}sh /podnest/{SCRIPT}
FROM {run} AS app
COPY --from=build /layers /layers
COPY --from=build /cnb/lifecycle/launcher /cnb/lifecycle/launcher
COPY --from=build --chown=0:0 /tmp/podnest-process /cnb/process
COPY --from=build /workspace /workspace
ENV CNB_LAYERS_DIR=/layers CNB_APP_DIR=/workspace CNB_PLATFORM_API={PLATFORM} \
CNB_DEPRECATION_MODE=quiet PATH=/cnb/process:/cnb/lifecycle:$PATH
WORKDIR /workspace
"
    )
}

/// What `env -0` wrote.
fn values(text: &[u8]) -> BTreeMap<String, String> {
    let ours = ["HOME", "HOSTNAME", "PWD", "OLDPWD", "SHLVL", "_"];
    String::from_utf8_lossy(text)
        .split('\0')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(name, _)| !ours.contains(name) && !name.starts_with("CNB_"))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

pub(crate) fn explain(images: &Images, error: Error) -> Error {
    let name = images.name;
    let nothing_fits = format!(
        "No {name} buildpack fits this app. The build log says what each of them looked for. \
         Railpack may know it, and adding a Dockerfile always works."
    );
    let no_command = "The buildpacks found no command that starts this app. Add a file named \
                      Procfile with a line such as \"web: npm start\".";
    let error = instead(error, SCRIPT, "20", &nothing_fits);
    instead(error, SCRIPT, "21", no_command)
}
