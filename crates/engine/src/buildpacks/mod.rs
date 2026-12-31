//! Builds with Nixpacks and with the buildpacks of Heroku and Paketo.
//!
//! Their own programs want Docker's socket, which a build must never get. So Podnest does the same
//! steps in BuildKit, like any other build: with the same memory limit, network and cache folders.

use std::{collections::BTreeMap, path::Path};

use podnest_core::{Error, Result};

use crate::build::{BuildRequest, Recipe, failed, fingerprint};

mod cloud_native;
mod nixpacks;

pub use cloud_native::Images;
pub(crate) use cloud_native::{explain, recipe};
pub(crate) use nixpacks::recipe as nixpacks;

/// Changes when a value changes, because BuildKit does not notice that by itself.
const VALUES: &str = "PODNEST_VALUES";

/// A build with a Dockerfile of Podnest. The files in `extra` are its context `podnest`.
fn with_dockerfile(
    context: &Path,
    dockerfile: String,
    ignore: Option<&str>,
    mut extra: Vec<(String, Vec<u8>)>,
    req: &BuildRequest,
    caches: &str,
) -> Recipe {
    extra.push(("Dockerfile".into(), dockerfile.into_bytes()));
    if let Some(ignore) = ignore {
        extra.push(("Dockerfile.dockerignore".into(), ignore.into()));
    }
    Recipe {
        context: context.to_owned(),
        extra,
        args: vec![
            "--frontend=dockerfile.v0".into(),
            "--local=context=app".into(),
            "--local=dockerfile=extra".into(),
            "--local=podnest=extra".into(),
            "--opt=context:podnest=local:podnest".into(),
            format!("--opt=build-arg:{VALUES}={}", fingerprint(&req.env)),
            format!("--opt=build-arg:BUILDKIT_CACHE_MOUNT_NS={caches}"),
        ],
        asks_for_secrets: false,
    }
}

/// One file of what a first build found out.
fn take(files: &mut BTreeMap<String, Vec<u8>>, name: &str) -> Result<Vec<u8>> {
    files.remove(name).ok_or_else(|| Error::Internal(anyhow::anyhow!("the build wrote no {name}")))
}

/// A line that gives the image a value. Nothing for a value that a Dockerfile cannot hold.
fn env_line(name: &str, value: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if name.is_empty() || !name.chars().all(plain) || value.contains(['\n', '\r', '\0']) {
        return None;
    }
    let mut text = String::new();
    for c in value.chars() {
        if ['\\', '"', '$'].contains(&c) {
            text.push('\\');
        }
        text.push(c);
    }
    Some(format!("ENV {name}=\"{text}\"\n"))
}

/// Says something else when the step that runs `script` ended with `code`.
fn instead(error: Error, script: &str, code: &str, message: &str) -> Error {
    let text = error.public_message();
    if text.contains(script) && text.trim_end().ends_with(&format!("exit code: {code}")) {
        return failed(message);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_cannot_become_another_line_of_the_dockerfile() {
        assert_eq!(env_line("A", r#"a "b" $C \"#).unwrap(), "ENV A=\"a \\\"b\\\" \\$C \\\\\"\n");
        for (name, value) in [("A", "x\nRUN y"), ("A B", "x"), ("A=\"\"\nRUN", "x"), ("", "x")] {
            assert_eq!(env_line(name, value), None, "{name} {value}");
        }
    }
}
