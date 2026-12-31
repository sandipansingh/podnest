use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{connections, sources},
    kinds::{ConnectionKind, SourceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter},
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

/// Where the code of a service comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SourceSpec {
    pub kind: SourceKind,
    /// The connection that may read it. Empty for what everyone can read.
    #[serde(default)]
    pub connection_id: Option<String>,
    /// The Git address, `owner/name` for GitHub, or the name of the image.
    #[serde(default)]
    pub repo: Option<String>,
    /// Empty means the repo's own main branch.
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub tag_pattern: Option<String>,
    /// The folder of the app, for repos that hold several.
    #[serde(default)]
    pub root_dir: String,
    /// Only pushes that change one of these deploy. Empty means every push.
    #[serde(default)]
    pub watch_paths: Vec<String>,
}

impl SourceSpec {
    pub fn of(kind: SourceKind) -> Self {
        Self {
            kind,
            connection_id: None,
            repo: None,
            branch: None,
            tag_pattern: None,
            root_dir: String::new(),
            watch_paths: Vec::new(),
        }
    }

    pub async fn find(db: &impl ConnectionTrait, service_id: &str) -> Result<Option<Self>> {
        let row = sources::Entity::find()
            .filter(sources::Column::ServiceId.eq(service_id))
            .one(db)
            .await?;
        Ok(row.map(|row| Self {
            kind: row.kind,
            connection_id: row.connection_id,
            repo: row.repo,
            branch: row.branch,
            tag_pattern: row.tag_pattern,
            root_dir: row.root_dir,
            watch_paths: serde_json::from_value(row.watch_paths.0).unwrap_or_default(),
        }))
    }

    /// Git and Docker get these texts as arguments, so nothing may look like an option.
    pub(crate) async fn check(&self, tx: &WriteTx, team_id: &str) -> Result<()> {
        let repo = self.repo.as_deref().unwrap_or_default();
        let text = |field: &str, value: &str| {
            let odd = |c: char| c.is_whitespace() || c.is_control();
            if value.is_empty() || value.starts_with('-') || value.contains(odd) {
                let message = format!("{field} is empty or has characters that are not allowed.");
                return Err(Error::invalid(field, message));
            }
            Ok(())
        };
        match self.kind {
            SourceKind::Github => {
                let part = |part: &str| {
                    let fine = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
                    !part.is_empty() && !part.starts_with(['.', '-']) && part.chars().all(fine)
                };
                if !repo.split_once('/').is_some_and(|(owner, name)| part(owner) && part(name)) {
                    return Err(Error::invalid("repo", "Write the GitHub repo as owner/name."));
                }
            }
            SourceKind::Git => {
                text("repo", repo)?;
                let web = repo.strip_prefix("https://").or_else(|| repo.strip_prefix("http://"));
                if web.is_some_and(|rest| rest.split('/').next().unwrap_or_default().contains('@'))
                {
                    let message = "Do not put a password or token in the address, because everyone \
                                   in the team can read it. Use a connection.";
                    return Err(Error::invalid("repo", message));
                }
                let ssh = repo.starts_with("ssh://")
                    || repo.split_once(':').is_some_and(|(host, path)| {
                        host.contains('@') && !host.contains('/') && !path.starts_with(':')
                    });
                if web.is_none() && !ssh {
                    let message = "The address must start with https://, http://, ssh:// or git@.";
                    return Err(Error::invalid("repo", message));
                }
            }
            SourceKind::Image => text("repo", repo)?,
            SourceKind::Upload | SourceKind::Inline => {}
        }
        for (field, value) in [("branch", &self.branch), ("tag_pattern", &self.tag_pattern)] {
            if let Some(value) = value {
                text(field, value)?;
            }
        }
        inside("root_dir", &self.root_dir)?;
        if let Some(id) = &self.connection_id {
            let connection = connections::Entity::find_by_id(id).one(&**tx).await?;
            connection
                .filter(|connection| connection.team_id == team_id)
                .filter(|found| {
                    matches!(found.kind, ConnectionKind::Git | ConnectionKind::Registry)
                })
                .ok_or_else(|| Error::not_found("connection"))?;
        }
        Ok(())
    }

    pub(crate) async fn save(&self, tx: &WriteTx, id: &str, service_id: &str) -> Result<()> {
        Self::remove(tx, service_id).await?;
        sources::Entity::insert(sources::ActiveModel {
            id: Set(id.to_owned()),
            service_id: Set(service_id.to_owned()),
            kind: Set(self.kind),
            connection_id: Set(self.connection_id.clone()),
            repo: Set(self.repo.clone()),
            branch: Set(self.branch.clone()),
            tag_pattern: Set(self.tag_pattern.clone()),
            root_dir: Set(self.root_dir.clone()),
            watch_paths: Set(Json(json!(self.watch_paths))),
        })
        .exec_without_returning(&**tx)
        .await?;
        Ok(())
    }

    pub(super) async fn remove(tx: &WriteTx, service_id: &str) -> Result<()> {
        sources::Entity::delete_many()
            .filter(sources::Column::ServiceId.eq(service_id))
            .exec(&**tx)
            .await?;
        Ok(())
    }
}

/// Refuses paths that lead out of the code. `engine` checks again, because of links.
pub(super) fn inside(field: &str, path: &str) -> Result<()> {
    let out = path.starts_with('/')
        || path.split(['/', '\\']).any(|part| part == "..")
        || path.chars().any(char::is_control);
    if out {
        return Err(Error::invalid(field, "The folder must be inside the repo, without \"..\"."));
    }
    Ok(())
}
