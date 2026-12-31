//! The code of an app from a pasted Dockerfile: only that text, with no files beside it.

use std::path::Path;

use podnest_actions::areas::services::{AppSettings, BuildMethod, PASTED_FILE, open_dockerfile};
use podnest_core::{Error, Result};
use podnest_db::entities::deploys;
use serde_json::json;

use crate::{Engine, build::Method};

/// What a deploy shows in place of a commit's message.
const MESSAGE: &str = "A pasted Dockerfile";

/// Writes the text of a deploy into an empty folder. Returns what to show instead of a commit's
/// message.
pub async fn get(
    engine: &Engine,
    row: &deploys::Model,
    settings: &AppSettings,
    into: &Path,
) -> Result<String> {
    let text = open_dockerfile(&engine.cx, &row.service_id, &json!(settings))?;
    let text = text.ok_or_else(|| {
        Error::conflict("Paste the Dockerfile of this app in its settings, then deploy it again.")
    })?;
    tokio::fs::write(into.join(PASTED_FILE), text.expose()).await?;
    // It can hold passwords, so `ADD .` must not put it into the image.
    tokio::fs::write(into.join(".dockerignore"), "*\n").await?;
    Ok(MESSAGE.to_owned())
}

/// The settings can only choose a stage.
pub fn method(settings: &AppSettings) -> Method {
    let stage = match &settings.build {
        BuildMethod::Dockerfile { stage, .. } => stage.clone(),
        _ => None,
    };
    Method::Dockerfile { path: PASTED_FILE.to_owned(), stage }
}

/// Says why a file is missing. Most such lines are refused when the text is saved, but what a
/// variable holds is known only in the build.
pub fn explain(error: Error) -> Error {
    match error {
        Error::Invalid { field, message } if misses_a_file(&message) => Error::Invalid {
            field,
            message: format!(
                "A pasted Dockerfile has no files beside it, so ADD and COPY cannot take one. \
                 {message}"
            ),
        },
        error => error,
    }
}

fn misses_a_file(message: &str) -> bool {
    message.contains("not found")
        && ["failed to calculate checksum", "failed to compute cache key"]
            .iter()
            .any(|part| message.contains(part))
}
