//! Nixpacks. Its program writes a Dockerfile, and would give the values of env vars to the build in
//! a way that leaves them in the image. Podnest changes that Dockerfile so that they are secrets.

use std::{collections::BTreeMap, path::Path};

use anyhow::anyhow;
use podnest_core::{Error, OrInternal, Result};
use serde::Deserialize;

use super::{VALUES, env_line, instead, take, with_dockerfile};
use crate::build::{BuildLog, BuildRequest, OUTPUT_DIR, Recipe, Work, failed, static_caddyfile};

const SCRIPT: &str = "nixpacks.sh";

/// Version 1.41.0, for both kinds of processor.
const PROGRAM: &str = "\
ARG TARGETARCH
FROM scratch AS amd64
ADD --checksum=sha256:0f55de7874507b9cf7502113120bd96f2ab6979f78d10eaf2eb2ade9207b3af6 \
https://github.com/railwayapp/nixpacks/releases/download/v1.41.0/nixpacks-v1.41.0-x86_64-unknown-linux-musl.tar.gz /nixpacks.tar.gz
FROM scratch AS arm64
ADD --checksum=sha256:912bd02dd2bb6f9c3a9ed965fe8a68b4aa318dc7a2546e2eca6f2806a894ba39 \
https://github.com/railwayapp/nixpacks/releases/download/v1.41.0/nixpacks-v1.41.0-aarch64-unknown-linux-musl.tar.gz /nixpacks.tar.gz
FROM ${TARGETARCH} AS program
FROM busybox:1.37@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028 AS plan
COPY --from=program /nixpacks.tar.gz /
RUN tar -xzf /nixpacks.tar.gz -C /bin nixpacks
COPY . /app
";

#[derive(Deserialize)]
struct Plan {
    #[serde(default)]
    variables: BTreeMap<String, String>,
}

pub(crate) async fn recipe(
    work: &Work,
    root: &Path,
    req: &BuildRequest,
    caches: &str,
    log: &BuildLog,
) -> Result<Recipe> {
    let folder = req.facts.get(OUTPUT_DIR);
    let mut names = vec![];
    for name in req.env.keys() {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if name.chars().all(plain) && !name.starts_with(|c: char| c.is_ascii_digit()) {
            names.push(name.as_str());
        } else {
            log.say(&format!("{name} is not available in the build, because of its name")).await;
        }
    }
    let script = vec![(SCRIPT.to_owned(), include_bytes!("nixpacks.sh").to_vec())];
    let ask = with_dockerfile(root, ask(&names, folder.is_some()), None, script, req, caches);
    let mut found = work.files(req, &ask, log).await.map_err(|error| {
        let message = "Nixpacks could not work out how to build this app. The build log says why. \
                       Adding a Dockerfile always works.";
        instead(error, SCRIPT, "20", message)
    })?;
    let plan: Plan = serde_json::from_slice(&take(&mut found, "plan.json")?).internal()?;
    let dockerfile = String::from_utf8(take(&mut found, "Dockerfile")?).internal()?;
    let mut dockerfile = rewrite(&dockerfile, &plan.variables, &names)?;
    if let Some(folder) = folder {
        dockerfile.push_str(&website(&dockerfile, folder)?);
        found.insert("Caddyfile".into(), static_caddyfile(true).into_bytes());
    }
    Ok(with_dockerfile(root, dockerfile, None, found.into_iter().collect(), req, caches))
}

/// A Dockerfile that gives back what Nixpacks writes. It gets the values of its own settings, and
/// only the names of all others.
fn ask(names: &[&str], website: bool) -> String {
    let (settings, others): (Vec<&str>, Vec<&str>) =
        names.iter().partition(|name| name.starts_with("NIXPACKS_"));
    let mounts = mounts(&settings);
    let settings = settings.iter().map(|name| format!(" --env {name}"));
    let others = others.iter().map(|name| format!(" --env {name}=podnest"));
    let mut args: String = settings.chain(others).collect();
    if website {
        // It wants one, although nothing is started.
        args.push_str(" --start-cmd true");
    }
    format!(
        "{PROGRAM}ARG {VALUES}
RUN --network=none --mount=type=bind,from=podnest,source={SCRIPT},target=/podnest/{SCRIPT} {mounts}sh /podnest/{SCRIPT}{args}
FROM scratch
COPY --from=plan /found /
"
    )
}

/// A last stage with only the finished files, from the stage before it.
fn website(dockerfile: &str, folder: &str) -> Result<String> {
    let built = dockerfile.lines().filter(|line| line.starts_with("FROM ")).count() - 1;
    let folder = format!("/app/{}/", folder.trim_matches('/')).replace('$', "\\$");
    let paths = serde_json::to_string(&[&folder, "/site/"]).internal()?;
    Ok(format!(
        "FROM caddy:2-alpine
COPY --from=podnest Caddyfile /etc/caddy/Caddyfile
COPY --from={built} {paths}
ENV PORT=8080
"
    ))
}

fn mounts(names: &[&str]) -> String {
    names.iter().map(|name| format!("--mount=type=secret,id={name},env={name} ")).collect()
}

/// Nixpacks declares all variables as arguments of the build and copies them into the image.
/// `variables` are all of them, and `secrets` those of the user, which only the steps get.
fn rewrite(
    dockerfile: &str,
    variables: &BTreeMap<String, String>,
    secrets: &[&str],
) -> Result<String> {
    let names: Vec<&str> = variables.keys().map(String::as_str).collect();
    let arguments = format!("ARG {}", names.join(" "));
    let copies: Vec<String> = names.iter().map(|name| format!("{name}=${name}")).collect();
    let copies = format!("ENV {}", copies.join(" "));
    let mounts = mounts(secrets);
    let mut seen = (names.is_empty(), names.is_empty());
    let mut text = String::new();
    // As Nixpacks has it, the steps before the arguments and those of a later stage do not get the
    // values. BuildKit would not notice there that one changed.
    let mut gets_values = false;
    for line in dockerfile.lines() {
        if line.starts_with("FROM ") {
            gets_values = false;
        }
        if !seen.0 && line.trim_end() == arguments {
            seen.0 = true;
            gets_values = true;
            text.push_str(&format!("ARG {VALUES}\n"));
        } else if !seen.1 && line.trim_end() == copies {
            seen.1 = true;
            for (name, value) in variables.iter().filter(|(name, _)| !secrets.contains(&&***name)) {
                let line = env_line(name, value).ok_or_else(|| {
                    failed(format!(
                        "The variable {name} from Nixpacks cannot be used. Its name may have only \
                         letters, digits and \"_\", and its value must be one line."
                    ))
                })?;
                text.push_str(&line);
            }
        } else if let Some(rest) = line.strip_prefix("COPY .nixpacks/") {
            text.push_str(&format!("COPY --from=podnest {rest}\n"));
        } else if let Some(rest) = line.strip_prefix("RUN ") {
            let mounts = if gets_values { mounts.as_str() } else { "" };
            text.push_str(&format!("RUN {mounts}{rest}\n"));
            // Nixpacks puts these folders into the profile of its own shell only. A person's start
            // command and scheduled jobs use another one.
            let folder = rest
                .strip_prefix("printf '\\nPATH=")
                .and_then(|rest| rest.strip_suffix(":$PATH' >> /root/.profile"));
            if let Some(folder) = folder.filter(|folder| !folder.contains(['\'', '"', ' ', '\\'])) {
                text.push_str(&format!("ENV PATH={folder}:$PATH\n"));
            }
        } else {
            text.push_str(line);
            text.push('\n');
        }
    }
    // Otherwise values could end up in the image.
    if seen != (true, true) {
        return Err(Error::Internal(anyhow!("Nixpacks wrote its variables in another way")));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRITTEN: &str = "\
FROM ghcr.io/railwayapp/nixpacks:ubuntu-1745885067
COPY .nixpacks/nixpkgs-1.nix .nixpacks/nixpkgs-1.nix
RUN nix-env -if .nixpacks/nixpkgs-1.nix
COPY .nixpacks/assets /assets/
ARG CI KEY
ENV CI=$CI KEY=$KEY
RUN --mount=type=cache,id=app-/root/npm,target=/root/.npm npm ci
RUN printf '\\nPATH=/app/node_modules/.bin:$PATH' >> /root/.profile
FROM ubuntu:noble
RUN true
CMD [\"npm run start\"]
";

    fn variables(all: &[(&str, &str)]) -> BTreeMap<String, String> {
        all.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn values_of_the_user_reach_the_steps_and_not_the_image() {
        let all = variables(&[("CI", "tr\"ue"), ("KEY", "podnest")]);
        let mount = "--mount=type=secret,id=KEY,env=KEY";
        assert_eq!(
            rewrite(WRITTEN, &all, &["KEY"]).unwrap(),
            format!(
                "\
FROM ghcr.io/railwayapp/nixpacks:ubuntu-1745885067
COPY --from=podnest nixpkgs-1.nix .nixpacks/nixpkgs-1.nix
RUN nix-env -if .nixpacks/nixpkgs-1.nix
COPY --from=podnest assets /assets/
ARG PODNEST_VALUES
ENV CI=\"tr\\\"ue\"
RUN {mount} --mount=type=cache,id=app-/root/npm,target=/root/.npm npm ci
RUN {mount} printf '\\nPATH=/app/node_modules/.bin:$PATH' >> /root/.profile
ENV PATH=/app/node_modules/.bin:$PATH
FROM ubuntu:noble
RUN true
CMD [\"npm run start\"]
"
            )
        );
    }

    #[test]
    fn a_dockerfile_of_another_shape_is_refused() {
        let all = variables(&[("CI", "true"), ("KEY", "podnest"), ("NEW", "1")]);
        assert_eq!(rewrite(WRITTEN, &all, &["KEY"]).unwrap_err().code(), "internal");
        let lines = variables(&[("CI", "true\nRUN x"), ("KEY", "podnest")]);
        assert_eq!(rewrite(WRITTEN, &lines, &["KEY"]).unwrap_err().code(), "invalid");
    }

    #[test]
    fn a_website_gets_the_files_of_the_last_stage() {
        let text = website(WRITTEN, "web/dist").unwrap();
        assert!(text.contains("COPY --from=1 [\"/app/web/dist/\",\"/site/\"]\n"), "{text}");
    }

    #[test]
    fn nixpacks_sees_only_the_values_of_its_own_settings() {
        let asked = ask(&["KEY", "NIXPACKS_NODE_VERSION"], false);
        assert!(asked.contains("id=NIXPACKS_NODE_VERSION,env=NIXPACKS_NODE_VERSION sh"));
        assert!(asked.contains(" --env NIXPACKS_NODE_VERSION --env KEY=podnest\n"));
        assert!(!asked.contains("id=KEY"));
    }
}
