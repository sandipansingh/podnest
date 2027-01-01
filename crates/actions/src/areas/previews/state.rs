//! What is saved about previews besides the table `previews`. Each is a row in `settings`.

use std::collections::{BTreeMap, HashSet};

use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{previews, services, settings},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Pull, data, files, refused, vars};
use crate::{
    Cx,
    areas::{deploys::deploy_group, git::fits, services::SourceSpec},
};

/// The name of the job's handler in `engine`, which removes the containers, images and network of
/// a closed preview. The payload also holds the `preview_id`.
pub const CLEAN: &str = "previews.clean";

/// With the ID of a service that gets previews.
const ON: &str = "previews_on:";
/// With the ID of a service. Holds [`Branches`].
const BRANCHES: &str = "previews_branches:";
/// With the ID of a service whose previews are not told as a comment on the pull request.
const QUIET: &str = "previews_quiet:";
/// With the ID of a service. See [`Wanted::only_touched`].
const TOUCHED: &str = "previews_touched:";
/// With the ID of a service. See [`Wanted::label`].
const LABEL: &str = "previews_label:";
/// With the ID of a service. See [`Wanted::any_base`].
const ANY_BASE: &str = "previews_any_base:";
/// With the ID of a preview. Holds [`Written`].
const COMMENT: &str = "preview_comment:";
/// With the ID of a preview. Holds [`Details`].
const DETAILS: &str = "preview:";
/// With the ID of a copy that runs a fork's code. Holds the approved commit, or null. It belongs to
/// the service, so the rule stays when the service moves.
const FORK: &str = "preview_fork:";

/// The env var with the number of the pull request, in the builds and containers of its preview.
pub const NUMBER: &str = "PODNEST_PULL_REQUEST";

/// The number in `previews.pull_request` for a preview of a branch. No host starts at it.
pub const OF_BRANCH: i64 = 0;

/// Which branches get a preview without a pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branches {
    pub on: bool,
    /// Patterns, in which `*` is any text and `?` is one character. Without one, every branch.
    pub names: Vec<String>,
    /// How many may be open at once.
    pub most: usize,
}

impl Default for Branches {
    fn default() -> Self {
        Self { on: false, names: Vec::new(), most: 5 }
    }
}

impl Branches {
    pub fn take(&self, branch: &str) -> bool {
        // Such names mean something else in the source of an app: the code of a fork, or a tag.
        self.on
            && !branch.is_empty()
            && !branch.starts_with("refs/")
            && (self.names.is_empty() || self.names.iter().any(|name| fits(name, branch)))
    }
}

/// What of an app gets previews.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Wanted {
    /// Whether each pull request does.
    #[serde(rename = "previews")]
    pub pulls: bool,
    pub branches: Branches,
    /// Whether a comment on the pull request says where the preview is.
    pub comments: bool,
    /// Whether a pull request gets none while it changes nothing in the folders that the app
    /// watches. Left out while it is off, so that changes from before it can still be undone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub only_touched: bool,
    /// Only pull requests with this label get one. Left out for the same reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Also pull requests into other branches than the one of the app, such as one into the branch of
    /// another pull request. Left out for the same reason.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub any_base: bool,
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            pulls: false,
            branches: Branches::default(),
            comments: true,
            only_touched: false,
            label: None,
            any_base: false,
        }
    }
}

impl Wanted {
    pub async fn read(db: &impl ConnectionTrait, service_id: &str) -> Result<Self> {
        let branches = read(db, &format!("{BRANCHES}{service_id}")).await?;
        let pulls = read(db, &format!("{ON}{service_id}")).await?.is_some();
        let any_base = match read(db, &format!("{ANY_BASE}{service_id}")).await? {
            Some(any_base) => any_base == json!(true),
            // Switched on before there was this choice. An app without a branch took all of them
            // then, and keeps them until somebody chooses.
            None if pulls => SourceSpec::find(db, service_id)
                .await?
                .is_some_and(|source| source.branch.is_none()),
            None => false,
        };
        Ok(Self {
            pulls,
            any_base,
            branches: branches
                .map(serde_json::from_value)
                .transpose()
                .internal()?
                .unwrap_or_default(),
            comments: read(db, &format!("{QUIET}{service_id}")).await?.is_none(),
            only_touched: read(db, &format!("{TOUCHED}{service_id}")).await?.is_some(),
            label: read(db, &format!("{LABEL}{service_id}"))
                .await?
                .and_then(|label| label.as_str().map(str::to_owned)),
        })
    }

    pub(super) async fn save(&self, tx: &WriteTx, service_id: &str) -> Result<()> {
        write(tx, &format!("{ON}{service_id}"), self.pulls.then_some(json!(true))).await?;
        write(tx, &format!("{QUIET}{service_id}"), (!self.comments).then_some(json!(true))).await?;
        let touched = self.only_touched.then_some(json!(true));
        write(tx, &format!("{TOUCHED}{service_id}"), touched).await?;
        let label = self.label.as_ref().map(|label| json!(label));
        write(tx, &format!("{LABEL}{service_id}"), label).await?;
        let any_base = (self.pulls || self.any_base).then(|| json!(self.any_base));
        write(tx, &format!("{ANY_BASE}{service_id}"), any_base).await?;
        let branches = (self.branches != Branches::default()).then(|| json!(self.branches));
        write(tx, &format!("{BRANCHES}{service_id}"), branches).await
    }

    /// Whether this preview may stay.
    pub fn keeps(&self, row: &previews::Model, details: &Details) -> bool {
        details.asked
            || if row.pull_request == OF_BRANCH {
                self.branches.take(&row.branch)
            } else {
                self.pulls
            }
    }

    /// Whether the labels of a pull request let it have one.
    pub fn takes(&self, pull: &Pull) -> bool {
        let Some(wanted) = &self.label else { return true };
        let wanted = wanted.to_lowercase();
        pull.labels.iter().flatten().any(|label| label.trim().to_lowercase() == wanted)
    }
}

/// Whether an environment is the preview of a branch. Pushes to it go through its app.
pub(crate) async fn is_of_branch(db: &impl ConnectionTrait, environment_id: &str) -> Result<bool> {
    let row = previews::Entity::find()
        .filter(previews::Column::EnvironmentId.eq(environment_id))
        .filter(previews::Column::PullRequest.eq(OF_BRANCH));
    Ok(row.one(db).await?.is_some())
}

/// The pull request that an environment is the preview of. `None` for every other environment.
pub(crate) async fn number_of(
    db: &impl ConnectionTrait,
    environment_id: &str,
) -> Result<Option<i64>> {
    let row = previews::Entity::find()
        .filter(previews::Column::EnvironmentId.eq(environment_id))
        .filter(previews::Column::PullRequest.ne(OF_BRANCH));
    Ok(row.one(db).await?.map(|row| row.pull_request))
}

/// What Podnest knows about the pull request or branch of a preview.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Details {
    /// The service that runs the preview.
    pub copy_id: String,
    pub title: String,
    pub commit: String,
    pub author: Option<String>,
    pub from_repo: Option<String>,
    pub from_fork: bool,
    /// Whether a person asked for it, so that it stays although the app wants none like it.
    #[serde(default)]
    pub asked: bool,
    /// Only for an app that runs a finished image: the tag that this preview runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// When it is closed if nobody asks for it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// Only for a fork: the commit a person said yes to.
    pub approved: Option<String>,
    /// When it was changed last, by the host's clock.
    pub changed_at: Option<i64>,
    /// The `closed_at` after which everything of it was removed from its server.
    pub cleaned: Option<i64>,
}

impl Details {
    pub fn needs_approval(&self) -> bool {
        self.from_fork && self.approved.as_ref() != Some(&self.commit)
    }

    pub(super) async fn find(db: &impl ConnectionTrait, preview_id: &str) -> Result<Self> {
        let value = read(db, &format!("{DETAILS}{preview_id}")).await?;
        let value = value.ok_or_else(|| Error::not_found("preview"))?;
        serde_json::from_value(value).internal()
    }

    pub(super) async fn save(&self, tx: &WriteTx, preview_id: &str) -> Result<()> {
        write(tx, &format!("{DETAILS}{preview_id}"), Some(json!(self))).await?;
        if self.from_fork {
            write(tx, &format!("{FORK}{}", self.copy_id), Some(json!(self.approved))).await?;
        }
        Ok(())
    }
}

/// The comment about a preview, and the pull request it is on: a preview can go from one to another,
/// and an app to another repository. There the same ID can be somebody else's comment.
#[derive(Serialize, Deserialize)]
struct Written {
    repo: String,
    pull_request: i64,
    id: String,
}

/// The ID that the Git host gave the comment about this preview. `None` if there is none in `repo`.
pub async fn comment_on(
    db: &impl ConnectionTrait,
    row: &previews::Model,
    repo: &str,
) -> Result<Option<String>> {
    let Some(value) = read(db, &format!("{COMMENT}{}", row.id)).await? else { return Ok(None) };
    let written: Written = serde_json::from_value(value).internal()?;
    let same = written.repo == repo && written.pull_request == row.pull_request;
    Ok(same.then_some(written.id))
}

/// Only `engine` calls it.
pub async fn save_comment(cx: &Cx, row: &previews::Model, repo: &str, id: &str) -> Result<()> {
    let written =
        Written { repo: repo.to_owned(), pull_request: row.pull_request, id: id.to_owned() };
    let tx = cx.db.begin_write().await?;
    write(&tx, &format!("{COMMENT}{}", row.id), Some(json!(written))).await?;
    tx.commit().await
}

/// By the ID of the preview.
pub async fn all_details(
    db: &impl ConnectionTrait,
    preview_ids: impl IntoIterator<Item = &str>,
) -> Result<BTreeMap<String, Details>> {
    let keys = preview_ids.into_iter().map(|id| format!("{DETAILS}{id}"));
    let rows = settings::Entity::find().filter(settings::Column::Key.is_in(keys)).all(db).await?;
    rows.into_iter()
        .map(|row| {
            let id = row.key.trim_start_matches(DETAILS).to_owned();
            Ok((id, serde_json::from_value(row.value.unwrap_or_default().0).internal()?))
        })
        .collect()
}

/// The services that run the open previews of an app.
pub(crate) async fn open_copies(
    db: &impl ConnectionTrait,
    service_id: &str,
) -> Result<Vec<String>> {
    let open = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(service_id))
        .filter(previews::Column::ClosedAt.is_null());
    let open = open.all(db).await?;
    let details = all_details(db, open.iter().map(|row| &*row.id)).await?;
    Ok(details.into_values().map(|one| one.copy_id).collect())
}

/// The services that run code from a fork.
pub(crate) async fn all_forks(db: &impl ConnectionTrait) -> Result<HashSet<String>> {
    let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(FORK));
    let rows = rows.all(db).await?.into_iter();
    Ok(rows.filter_map(|row| row.key.strip_prefix(FORK).map(str::to_owned)).collect())
}

/// Whether a service runs code from a fork. It gets no env vars of the team or the project.
pub async fn is_fork(db: &impl ConnectionTrait, service_id: &str) -> Result<bool> {
    Ok(read(db, &format!("{FORK}{service_id}")).await?.is_some())
}

/// Refuses a commit of a fork that no person approved, and a preview without its data. Every deploy
/// asks this, whoever starts it.
pub(crate) async fn check_commit(
    db: &impl ConnectionTrait,
    service_id: &str,
    commit: Option<&str>,
) -> Result<()> {
    data::check_ready(db, service_id).await?;
    let Some(approved) = read(db, &format!("{FORK}{service_id}")).await? else { return Ok(()) };
    if commit.is_some() && approved.as_str() == commit {
        return Ok(());
    }
    Err(Error::conflict(
        "This code comes from another repository. A person has to look at the commit and approve \
         it first.",
    ))
}

/// Lets `engine` remove what a closed preview left on the server.
pub async fn clean_later(cx: &Cx, tx: &WriteTx, preview_id: &str, copy_id: &str) -> Result<()> {
    let copy = services::Entity::find_by_id(copy_id).one(&**tx).await?;
    let Some(copy) = copy else { return Ok(()) };
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": CLEAN, "preview_id": preview_id }),
        server_id: copy.server_id,
        // In line with the builds: when the pull request opens again, its deploy comes after this,
        // or replaces it.
        group_key: Some(deploy_group(copy_id)),
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await.map(drop)
}

/// Notes that nothing of a closed preview is left on its server. `row` is from before that work.
pub async fn cleaned(cx: &Cx, row: &previews::Model) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    let mut details = Details::find(&*tx, &row.id).await?;
    details.cleaned = row.closed_at;
    details.save(&tx, &row.id).await?;
    tx.commit().await
}

/// Removes the rows here that belong to nothing any more. Only `engine` calls it.
pub async fn forget_lost(cx: &Cx) -> Result<()> {
    let tx = cx.db.begin_write().await?;
    let services: HashSet<String> = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .into_tuple()
        .all(&*tx)
        .await?
        .into_iter()
        .collect();
    let previews: HashSet<String> = previews::Entity::find()
        .select_only()
        .column(previews::Column::Id)
        .into_tuple()
        .all(&*tx)
        .await?
        .into_iter()
        .collect();
    let of_services = [
        ON,
        BRANCHES,
        QUIET,
        TOUCHED,
        LABEL,
        ANY_BASE,
        FORK,
        data::FROM,
        data::COPIED,
        files::FILES,
        refused::REFUSED,
        vars::VARS,
    ];
    let known = of_services.map(|start| (start, &services)).into_iter();
    let known = known.chain([(DETAILS, &previews), (COMMENT, &previews)]);
    for (start, there) in known {
        let rows = settings::Entity::find().filter(settings::Column::Key.starts_with(start));
        for row in rows.all(&*tx).await? {
            if row.key.strip_prefix(start).is_some_and(|id| !there.contains(id)) {
                settings::Entity::delete_by_id(row.id).exec(&*tx).await?;
            }
        }
    }
    tx.commit().await
}

pub(super) async fn read(db: &impl ConnectionTrait, key: &str) -> Result<Option<Value>> {
    let row = settings::Entity::find().filter(settings::Column::Key.eq(key)).one(db).await?;
    Ok(row.map(|row| row.value.unwrap_or_default().0))
}

pub(super) async fn write(tx: &WriteTx, key: &str, value: Option<Value>) -> Result<()> {
    settings::Entity::delete_many().filter(settings::Column::Key.eq(key)).exec(&**tx).await?;
    if let Some(value) = value {
        settings::Entity::insert(settings::ActiveModel {
            id: Set(new_id("set")),
            key: Set(key.to_owned()),
            value: Set(Some(Json(value))),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
    }
    Ok(())
}
