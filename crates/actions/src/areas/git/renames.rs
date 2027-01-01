//! A repository that was renamed or moved at its host keeps its number there. Podnest remembers the
//! number of each repository that it deploys, so the next push brings the new name.

use std::collections::BTreeMap;

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{connections, settings, sources},
    kinds::SourceKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter,
        sea_query::Expr,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Action, Actor, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        connections::{is_github_com, target_of},
        repo_ids,
        services::{Found, SourceSpec},
    },
    register_action, run,
};

/// The row in `settings` with this and the ID of a connection holds the names by their numbers.
const KEY: &str = "git_repos:";

type Names = BTreeMap<String, String>;

/// Call this for every message of a host that was signed right, before looking for its apps. `number`
/// is the host's own ID of the repository. `ask` asks the host which name it has now, because all
/// repositories of a connection can share one secret. Without the same answer, nothing changes.
pub async fn seen(
    cx: &Cx,
    actor: &Actor,
    connection: &connections::Model,
    number: &str,
    name: &str,
    ask: impl AsyncFnOnce() -> Option<String>,
) -> Result<()> {
    let db = cx.db.read();
    let names = read(db, &connection.id).await?;
    let old = names.get(number);
    if old.is_some_and(|old| old.eq_ignore_ascii_case(name)) {
        return Ok(());
    }
    let with_public = is_github_com(&cx.secrets, connection);
    let used = !apps(db, connection, number, name, with_public).await?.is_empty();
    if !used && old.is_none() {
        return Ok(());
    }
    if !ask().await.is_some_and(|now| now.eq_ignore_ascii_case(name)) {
        return Ok(());
    }
    if let Some(old) = old {
        // The old name may belong to another repository by now.
        let is_taken =
            names.iter().any(|(id, name)| id != number && name.eq_ignore_ascii_case(old));
        if !is_taken && !apps(db, connection, number, old, with_public).await?.is_empty() {
            let action = FollowRename {
                connection_id: connection.id.clone(),
                number: number.to_owned(),
                from: old.clone(),
                to: name.to_owned(),
                with_public,
            };
            return match run(cx, actor, action).await {
                // A name that no source may have. The apps keep the old one.
                Err(Error::Invalid { .. }) => Ok(()),
                done => done.map(drop),
            };
        }
    }
    let tx = cx.db.begin_write().await?;
    save(&tx, &connection.id, number, used.then_some(name)).await?;
    tx.commit().await
}

/// The sources of a team that get this repository through the connection, also those in the bin.
/// Not those whose code came from another number so far: that one only had the same name.
async fn apps(
    db: &impl ConnectionTrait,
    connection: &connections::Model,
    number: &str,
    repo: &str,
    with_public: bool,
) -> Result<Vec<String>> {
    let mut wanted = Condition::any().add(sources::Column::ConnectionId.eq(&connection.id));
    if with_public {
        // A public repository needs no connection to be read.
        let open = Condition::all()
            .add(sources::Column::Kind.eq(SourceKind::Github))
            .add(sources::Column::ConnectionId.is_null());
        wanted = wanted.add(open);
    }
    let mut apps = Vec::new();
    for source in sources::Entity::find().filter(wanted).all(db).await? {
        if !source.repo.is_some_and(|own| own.eq_ignore_ascii_case(repo)) {
            continue;
        }
        let service_id = &source.service_id;
        let is_theirs = match &source.connection_id {
            Some(id) => repo_ids::of(db, service_id, id, repo).await?.is_none_or(|id| id == number),
            None => Found::find(db, service_id).await?.place.project.team_id == connection.team_id,
        };
        if is_theirs {
            apps.push(source.id);
        }
    }
    apps.sort_unstable();
    Ok(apps)
}

async fn read(db: &impl ConnectionTrait, connection_id: &str) -> Result<Names> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{KEY}{connection_id}")))
        .one(db)
        .await?;
    let names = row.and_then(|row| row.value).map(|value| serde_json::from_value(value.0));
    Ok(names.transpose().internal()?.unwrap_or_default())
}

async fn save(tx: &WriteTx, connection_id: &str, number: &str, name: Option<&str>) -> Result<()> {
    let mut names = read(&**tx, connection_id).await?;
    match name {
        Some(name) => names.insert(number.to_owned(), name.to_owned()),
        None => names.remove(number),
    };
    let key = format!("{KEY}{connection_id}");
    settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
    if !names.is_empty() {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key),
            value: Set(Some(Json(json!(names)))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}

/// Gives every app of a renamed repository its new name.
#[derive(Serialize, Deserialize)]
pub struct FollowRename {
    connection_id: String,
    number: String,
    from: String,
    to: String,
    with_public: bool,
}

register_action!(FollowRename);

impl FollowRename {
    async fn connection(&self, tx: &WriteTx) -> Result<connections::Model> {
        let row = connections::Entity::find_by_id(&self.connection_id).one(&**tx).await?;
        row.ok_or_else(|| Error::not_found("connection"))
    }

    async fn apps(&self, tx: &WriteTx) -> Result<Vec<String>> {
        apps(&**tx, &self.connection(tx).await?, &self.number, &self.from, self.with_public).await
    }
}

#[async_trait]
impl Action for FollowRename {
    const NAME: &'static str = "git.follow_rename";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let row = self.connection(tx).await?;
        Ok(target_of(&row.team_id, &row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let sources = self.apps(tx).await?;
        Ok(Change {
            before: json!({ "repo": self.from, "sources": sources }),
            after: json!({ "repo": self.to, "sources": sources }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let apps = self.apps(tx).await?;
        let team_id = self.connection(tx).await?.team_id;
        let rows = sources::Entity::find().filter(sources::Column::Id.is_in(apps.clone()));
        for row in rows.all(&**tx).await? {
            let source = SourceSpec::find(&**tx, &row.service_id).await?;
            let mut source = source.ok_or_else(|| Error::not_found("source"))?;
            source.repo = Some(self.to.clone());
            source.check(tx, &team_id).await?;
            repo_ids::rename(tx, &row.service_id, &self.connection_id, &self.from, &self.to)
                .await?;
        }
        sources::Entity::update_many()
            .col_expr(sources::Column::Repo, Expr::value(self.to.clone()))
            .filter(sources::Column::Id.is_in(apps.clone()))
            .exec(&**tx)
            .await?;
        save(tx, &self.connection_id, &self.number, Some(&self.to)).await?;
        let back = Self {
            connection_id: self.connection_id.clone(),
            number: self.number.clone(),
            from: self.to.clone(),
            to: self.from.clone(),
            with_public: self.with_public,
        };
        let undo = Undo::Run {
            action: Self::NAME,
            args: serde_json::to_value(back).internal()?,
            expects: json!({ "repo": self.to, "sources": apps }),
        };
        Ok((Ref { id: self.connection_id.clone() }, undo))
    }
}
