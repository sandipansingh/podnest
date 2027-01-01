//! Builds with the repo's own Dockerfile.

use std::path::Path;

use podnest_core::{Error, Result};

use super::{Recipe, source};

pub const DEFAULT: &str = "Dockerfile";

pub fn recipe(root: &Path, path: &str, stage: Option<&str>) -> Result<Recipe> {
    let file = source::file(root, path)?;
    let text = std::fs::read_to_string(&file)
        .map_err(|_| Error::invalid("source", format!("\"{path}\" could not be read.")))?;
    // BuildKit gets the path as it is written, and follows links inside the context itself.
    let path = path.trim_start_matches('/');
    let mut args = vec![
        "--frontend=dockerfile.v0".into(),
        "--local=context=app".into(),
        "--local=dockerfile=app".into(),
        format!("--opt=filename={path}"),
    ];
    args.extend(stage.map(|stage| format!("--opt=target={stage}")));
    Ok(Recipe {
        context: root.to_owned(),
        extra: vec![],
        args,
        asks_for_secrets: text.contains("secret"),
    })
}

/// The same for a Dockerfile that is not in the context.
pub fn written(root: &Path, text: &str, ignore: Option<&str>, stage: Option<&str>) -> Recipe {
    let mut args = vec![
        "--frontend=dockerfile.v0".into(),
        "--local=context=app".into(),
        "--local=dockerfile=extra".into(),
        format!("--opt=filename={DEFAULT}"),
    ];
    args.extend(stage.map(|stage| format!("--opt=target={stage}")));
    let mut extra = vec![(DEFAULT.to_owned(), text.as_bytes().to_vec())];
    extra.extend(ignore.map(|text| (format!("{DEFAULT}.dockerignore"), text.as_bytes().to_vec())));
    Recipe { context: root.to_owned(), extra, args, asks_for_secrets: text.contains("secret") }
}
