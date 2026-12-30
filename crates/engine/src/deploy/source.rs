//! Gets the code of a service. New kinds of source are added here.

use std::path::Path;

use podnest_actions::areas::services::SourceSpec;
use podnest_core::{Error, Result, Secret};
use podnest_db::kinds::SourceKind;

use crate::build::{Commit, fetch, newest};

/// Puts the files of a commit, or of the newest one, into an empty folder.
pub async fn get(source: &SourceSpec, commit: Option<&str>, into: &Path) -> Result<Commit> {
    let url = address(source)?;
    let mut wanted = Commit::default();
    match commit {
        // Git servers only give out whole ones.
        Some(commit) if !matches!(commit.len(), 40 | 64) => {
            return Err(Error::invalid("commit_sha", "Please give the full ID of the commit."));
        }
        Some(commit) => wanted.id = commit.to_owned(),
        None => wanted = newest(&url, source.branch.as_deref()).await?,
    }
    let got = fetch(&url, &wanted.id, into).await?;
    Ok(Commit { branch: wanted.branch, ..got })
}

fn address(source: &SourceSpec) -> Result<Secret> {
    let repo = source.repo.as_deref().unwrap_or_default();
    match source.kind {
        // Private repositories come with the connections.
        _ if source.connection_id.is_some() => Err(Error::NotBuiltYet),
        SourceKind::Git => Ok(repo.into()),
        SourceKind::Github => Ok(format!("https://github.com/{repo}.git").into()),
        SourceKind::Image | SourceKind::Upload | SourceKind::Inline => Err(Error::NotBuiltYet),
    }
}
