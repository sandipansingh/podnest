//! Creating, renaming, deleting and restoring projects.

use async_trait::async_trait;
use podnest_core::{Error, Result, clean_name, new_id, slug};
use podnest_db::{
    WriteTx,
    entities::{deploys, environments, jobs, projects, services, volumes},
    kinds::{DeployState, EnvironmentKind, JobState},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait,
        ActiveValue::Set,
        ColumnTrait, EntityTrait, IntoActiveModel, PaginatorTrait, QueryFilter, QuerySelect,
        QueryTrait,
        sea_query::{Expr, SelectStatement},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        deploys::{RUNNING, deploy_group},
        teams::limits,
    },
    register_action,
};

/// Creates a project with one environment, "production".
#[derive(Serialize, Deserialize)]
pub struct CreateProject {
    id: String,
    environment_id: String,
    pub team_id: String,
    pub name: String,
}

impl CreateProject {
    pub fn new(team_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: new_id("prj"),
            environment_id: new_id("env"),
            team_id: team_id.into(),
            name: name.into(),
        }
    }
}

register_action!(CreateProject);

#[async_trait]
impl Action for CreateProject {
    const NAME: &'static str = "projects.create";
    const PERMISSION: &'static str = "projects.create";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, _tx: &WriteTx) -> Result<Target> {
        Ok(Target {
            team_id: self.team_id.clone(),
            project_id: None,
            environment_id: None,
            kind: "project",
            id: Some(self.id.clone()),
        })
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let name = clean_name(&self.name)?;
        let slug = free_slug(tx, &self.team_id, &name).await?;
        Ok(Change { after: json!({ "name": name, "slug": slug }), ..Default::default() })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let name = clean_name(&self.name)?;
        projects::Entity::insert(projects::ActiveModel {
            id: Set(self.id.clone()),
            team_id: Set(self.team_id.clone()),
            slug: Set(free_slug(tx, &self.team_id, &name).await?),
            name: Set(name),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        environments::Entity::insert(environments::ActiveModel {
            id: Set(self.environment_id.clone()),
            project_id: Set(self.id.clone()),
            name: Set("production".to_owned()),
            kind: Set(EnvironmentKind::Production),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let undo = Undo::Run {
            action: DeleteProject::NAME,
            args: json!({ "id": self.id }),
            expects: describe(tx, &find(tx, &self.id).await?).await?,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Its address stays the same, because links to it would break.
#[derive(Serialize, Deserialize)]
pub struct RenameProject {
    pub id: String,
    pub name: String,
}

register_action!(RenameProject);

#[async_trait]
impl Action for RenameProject {
    const NAME: &'static str = "projects.rename";
    const PERMISSION: &'static str = "projects.update";
    const RISK: Risk = Risk::Safe;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find_active(tx, &self.id).await.map(target)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let project = find_active(tx, &self.id).await?;
        Ok(Change {
            before: json!({ "name": project.name }),
            after: json!({ "name": clean_name(&self.name)? }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, _cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let project = find_active(tx, &self.id).await?;
        let name = clean_name(&self.name)?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "name": project.name }),
            expects: json!({ "name": name }),
        };
        let mut project = project.into_active_model();
        project.name = Set(name);
        project.update(&**tx).await?;
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Moves a project and everything in it to the bin, where it stays for 7 days.
#[derive(Serialize, Deserialize)]
pub struct DeleteProject {
    pub id: String,
}

register_action!(DeleteProject);

#[async_trait]
impl Action for DeleteProject {
    const NAME: &'static str = "projects.delete";
    const PERMISSION: &'static str = "projects.delete";
    const RISK: Risk = Risk::Risky;
    const AI_MAY_BE_ALLOWED: bool = true;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find_active(tx, &self.id).await.map(target)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let project = find_active(tx, &self.id).await?;
        let before = describe(tx, &project).await?;
        let warnings = match before["services"].as_u64() {
            None | Some(0) => Vec::new(),
            Some(1) => vec!["1 service in it stops.".to_owned()],
            Some(count) => vec![format!("{count} services in it stop.")],
        };
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let project = find_active(tx, &self.id).await?;
        // One time for all: whatever has the same one comes back with the project.
        let now = Some(cx.clock.now_ms());
        move_children(cx, tx, &self.id, None, now).await?;
        let mut row = project.into_active_model();
        row.deleted_at = Set(now);
        let project = row.update(&**tx).await?;
        let undo = Undo::Run {
            action: RestoreProject::NAME,
            args: json!({ "id": self.id }),
            expects: describe(tx, &project).await?,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Takes a project out of the bin, with what was deleted together with it.
#[derive(Serialize, Deserialize)]
pub struct RestoreProject {
    pub id: String,
}

register_action!(RestoreProject);

#[async_trait]
impl Action for RestoreProject {
    const NAME: &'static str = "projects.restore";
    const PERMISSION: &'static str = "projects.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        find(tx, &self.id).await.map(target)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let project = find(tx, &self.id).await?;
        if project.deleted_at.is_none() {
            return Err(Error::conflict("This project is not in the bin."));
        }
        let before = describe(tx, &project).await?;
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        Ok(Change { before, after, warnings: Vec::new() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let project = find(tx, &self.id).await?;
        move_children(cx, tx, &self.id, project.deleted_at, None).await?;
        let mut row = project.into_active_model();
        row.deleted_at = Set(None);
        let project = row.update(&**tx).await?;
        let environments = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(&*self.id))
            .filter(environments::Column::DeletedAt.is_null());
        for environment in environments.all(&**tx).await? {
            limits::hold(tx, &environment.id, None).await?;
        }
        let undo = Undo::Run {
            action: DeleteProject::NAME,
            args: json!({ "id": self.id }),
            expects: describe(tx, &project).await?,
        };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

async fn find(tx: &WriteTx, id: &str) -> Result<projects::Model> {
    let project = projects::Entity::find_by_id(id).one(&**tx).await?;
    project.ok_or_else(|| Error::not_found("project"))
}

/// Like `find`, but not in the bin.
pub(crate) async fn find_active(tx: &WriteTx, id: &str) -> Result<projects::Model> {
    let project = find(tx, id).await?;
    if project.deleted_at.is_some() { Err(Error::not_found("project")) } else { Ok(project) }
}

pub(crate) fn target(project: projects::Model) -> Target {
    Target {
        team_id: project.team_id,
        project_id: Some(project.id.clone()),
        environment_id: None,
        kind: "project",
        id: Some(project.id),
    }
}

/// What a person should know before it is deleted or restored. `services` are the ones in the same
/// state as the project, so undo notices when some were added or removed since.
pub(crate) async fn describe(tx: &WriteTx, project: &projects::Model) -> Result<Value> {
    let services = services::Entity::find()
        .filter(services::Column::EnvironmentId.in_subquery(environment_ids(&project.id)))
        .filter(same_time(services::Column::DeletedAt, project.deleted_at))
        .count(&**tx)
        .await?;
    Ok(json!({
        "name": project.name,
        "services": services,
        "in_bin": project.deleted_at.is_some(),
    }))
}

pub(crate) async fn free_slug(tx: &WriteTx, team_id: &str, name: &str) -> Result<String> {
    let taken: Vec<String> = projects::Entity::find()
        .select_only()
        .column(projects::Column::Slug)
        .filter(projects::Column::TeamId.eq(team_id))
        .into_tuple()
        .all(&**tx)
        .await?;
    Ok(slug(name, |slug| taken.iter().any(|taken| taken == slug)))
}

fn environment_ids(project_id: &str) -> SelectStatement {
    environments::Entity::find()
        .select_only()
        .column(environments::Column::Id)
        .filter(environments::Column::ProjectId.eq(project_id))
        .into_query()
}

pub(crate) fn same_time(column: impl ColumnTrait, at: Option<i64>) -> Expr {
    at.map_or_else(|| column.is_null(), |at| column.eq(at))
}

/// Everything in a project carries the same time as the project itself. What went into the bin
/// earlier has another time, so it stays there when the project comes back.
async fn move_children(
    cx: &Cx,
    tx: &WriteTx,
    project_id: &str,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<()> {
    let services = services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::EnvironmentId.in_subquery(environment_ids(project_id)))
        .into_query();
    move_services(cx, tx, services, from, to).await?;
    environments::Entity::update_many()
        .col_expr(environments::Column::DeletedAt, Expr::value(to))
        .filter(environments::Column::ProjectId.eq(project_id))
        .filter(same_time(environments::Column::DeletedAt, from))
        .exec(&**tx)
        .await?;
    Ok(())
}

/// The IDs of all services in these environments.
pub(crate) fn services_in<'a>(environments: impl IntoIterator<Item = &'a str>) -> SelectStatement {
    services::Entity::find()
        .select_only()
        .column(services::Column::Id)
        .filter(services::Column::EnvironmentId.is_in(environments))
        .into_query()
}

/// Moves services and their volumes into or out of the bin. What is still being built of them stops,
/// because nobody could stop it there, and the next app waits for its place.
pub(crate) async fn move_services(
    cx: &Cx,
    tx: &WriteTx,
    ids: SelectStatement,
    from: Option<i64>,
    to: Option<i64>,
) -> Result<()> {
    let servers: Vec<String> = services::Entity::find()
        .select_only()
        .column(services::Column::ServerId)
        .distinct()
        .filter(services::Column::Id.in_subquery(ids.clone()))
        .into_tuple()
        .all(&**tx)
        .await?;
    if to.is_some() {
        let moved: Vec<String> = services::Entity::find()
            .select_only()
            .column(services::Column::Id)
            .filter(services::Column::Id.in_subquery(ids.clone()))
            .filter(same_time(services::Column::DeletedAt, from))
            .into_tuple()
            .all(&**tx)
            .await?;
        stop_deploys(tx, &moved, "It was deleted before this deploy was over.").await?;
    }
    volumes::Entity::update_many()
        .col_expr(volumes::Column::DeletedAt, Expr::value(to))
        .filter(volumes::Column::ServiceId.in_subquery(ids.clone()))
        .filter(same_time(volumes::Column::DeletedAt, from))
        .exec(&**tx)
        .await?;
    services::Entity::update_many()
        .col_expr(services::Column::DeletedAt, Expr::value(to))
        .filter(services::Column::Id.in_subquery(ids))
        .filter(same_time(services::Column::DeletedAt, from))
        .exec(&**tx)
        .await?;
    for server in servers {
        repair(cx, tx, server).await?;
    }
    Ok(())
}

/// Stops all deploys of these services that are not over.
pub(crate) async fn stop_deploys(tx: &WriteTx, ids: &[String], reason: &str) -> Result<()> {
    deploys::Entity::update_many()
        .col_expr(deploys::Column::State, Expr::value(DeployState::Canceled))
        .col_expr(deploys::Column::Reason, Expr::value(reason))
        .filter(deploys::Column::ServiceId.is_in(ids))
        .filter(deploys::Column::State.is_in(RUNNING))
        .exec(&**tx)
        .await?;
    // A running build learns it with its next heartbeat, and removes what it made.
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
        .filter(jobs::Column::GroupKey.is_in(ids.iter().map(|id| deploy_group(id))))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .exec(&**tx)
        .await?;
    Ok(())
}

/// Lets `engine` start, stop and route what this change needs, now instead of within a minute.
async fn repair(cx: &Cx, tx: &WriteTx, server_id: String) -> Result<()> {
    let job = NewJob {
        kind: JobKind::Update,
        payload: json!({ "handler": "repair" }),
        group_key: Some(format!("repair:{server_id}")),
        server_id,
        run_at_ms: cx.clock.now_ms(),
    };
    queue::enqueue(tx, job).await?;
    Ok(())
}
