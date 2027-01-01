//! Moving a project to another team, such as from an agency to its client.
//!
//! Everything below the project keeps its ID and goes on running: only `projects.team_id` changes.
//! So the danger is what belongs to the old team and is still named somewhere below the project.
//! [`MoveProject`] refuses as long as it finds something of that kind that it cannot cut by itself,
//! and it looks at the rows each time, never at a note that says somebody prepared it.
//!
//! What only `engine` can clean up, [`PrepareMove`] does before, while the project still belongs to
//! the old team: earlier versions that hold values of the old team, and networks that reach the
//! private network of the server.

mod cut;
mod found;
#[cfg(test)]
mod tests;
mod versions;

use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{backup_plans, crons, domains, jobs, projects, settings, teams, volumes},
    kinds::{JobState, ServiceKind, VolumeKind},
    queue::{self, JobKind, NewJob},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter,
        QueryOrder,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::{
    Access, Action, Actor, Change, Cx, GIVE_ACCESS, LOCAL_SERVER, Ref, Risk, Target, Undo,
    areas::{crons as crons_area, projects as projects_area, teams::limits},
    audit::record_at,
    register_action,
    run::{Stop, require},
};
use found::Found;
pub use found::{is_private, networks_to_renew};
pub use versions::{
    forget as forget_version, is_to_remove as is_version_to_remove, to_remove as versions_to_remove,
};

/// The group of the job that prepares a project, so that it never runs twice at once.
fn group(project_id: &str) -> String {
    format!("team_move:{project_id}")
}

/// What a person sees before a project moves.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = TeamMove)]
pub struct Look {
    /// What somebody has to change first. As long as there is one, the project stays.
    pub blockers: Vec<String>,
    /// What Podnest has to clean up before. Empty if there is nothing.
    pub prepare: Option<Prepare>,
    /// It is being cleaned up right now.
    pub preparing: bool,
    /// Why the last clean-up failed.
    pub problem: Option<String>,
    /// What stays with the old team, or ends.
    pub stays: Vec<String>,
    /// What else to know.
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = TeamMoveCleanUp)]
pub struct Prepare {
    /// So many earlier versions hold values of the old team, and are removed.
    pub versions: usize,
    /// So many environments get a new network. Their apps lose their connections for a moment.
    pub networks: usize,
}

impl Prepare {
    fn new(versions: usize, networks: usize) -> Option<Self> {
        (versions + networks > 0).then_some(Self { versions, networks })
    }
}

/// Shows what stands in the way and what stays behind. It takes the same rights as the move, and
/// changes nothing.
pub async fn look(cx: &Cx, actor: &Actor, action: &MoveProject) -> Result<Look> {
    let found = {
        let tx = cx.db.begin_write().await?;
        allowed(cx, &tx, actor, action).await?;
        Found::all(&tx, &action.project(&tx).await?, &action.team_id).await?
    };
    // There can be thousands of versions, and nobody else can change anything during a write.
    let db = cx.db.read();
    let mut in_versions = versions::blockers(db, &found).await?;
    in_versions.extend(versions::problems(cx, db, &found).await?);
    let to_remove = versions::to_remove(cx, db, &action.project_id).await?.len();

    // Never saved. The limits can only be asked after the change.
    let tx = cx.db.begin_write().await?;
    allowed(cx, &tx, actor, action).await?;
    let project = action.project(&tx).await?;
    let found = Found::all(&tx, &project, &action.team_id).await?;
    let mut look = Look {
        blockers: found.blockers(&tx).await?,
        prepare: Prepare::new(to_remove, found.networks_to_renew(&tx).await?.len()),
        preparing: is_preparing(&*tx, &project.id).await?,
        stays: found.stays(&tx).await?,
        warnings: found.warnings(&tx).await?,
        problem: None,
    };
    for blocker in in_versions {
        if !look.blockers.contains(&blocker) {
            look.blockers.push(blocker);
        }
    }
    if look.prepare.is_some() && !look.preparing {
        look.problem = last_problem(&*tx, &project.id).await?;
    }
    if look.blockers.is_empty() {
        match action.change(cx, &tx, &project, &found).await {
            Err(Error::Conflict { message }) => look.blockers.push(message),
            result => result?,
        }
    }
    Ok(look)
}

/// The rights alone, without what stands in the way.
async fn allowed(cx: &Cx, tx: &WriteTx, actor: &Actor, action: &MoveProject) -> Result<()> {
    let access = Access::load(&**tx, actor, cx.clock.now_ms()).await?;
    let own = (MoveProject::PERMISSION.to_owned(), action.target(tx).await?);
    for (permission, target) in std::iter::once(own).chain(action.needs(tx).await?) {
        require(&access, &permission, MoveProject::NAME, &target).map_err(Stop::into_error)?;
    }
    Ok(())
}

async fn jobs_of(db: &impl ConnectionTrait, project_id: &str) -> Result<Vec<jobs::Model>> {
    let own = jobs::Entity::find().filter(jobs::Column::GroupKey.eq(group(project_id)));
    Ok(own.order_by_desc(jobs::Column::Id).all(db).await?)
}

async fn is_preparing(db: &impl ConnectionTrait, project_id: &str) -> Result<bool> {
    let all = jobs_of(db, project_id).await?;
    Ok(all.iter().any(|job| [JobState::Waiting, JobState::Running].contains(&job.state)))
}

async fn last_problem(db: &impl ConnectionTrait, project_id: &str) -> Result<Option<String>> {
    let last = jobs_of(db, project_id).await?.into_iter().next();
    Ok(last.filter(|job| job.state == JobState::Failed).and_then(|job| job.error))
}

/// The project and the team that gets it, for both changes here.
macro_rules! place {
    ($type:ident) => {
        impl $type {
            async fn project(&self, tx: &WriteTx) -> Result<projects::Model> {
                projects_area::find_active(tx, &self.project_id).await
            }

            /// Whoever moves a project can read its env vars and run its code in the new team. So it
            /// takes what a copy takes in the old team, and what making it all takes in the new one.
            async fn both_sides(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
                let project = self.project(tx).await?;
                let (from, to) = (projects_area::target(project), whole_team(&self.team_id));
                let has = kinds_in(tx, &self.project_id).await?;
                let old = ["services.update", "env_vars.update"]
                    .into_iter()
                    .chain(has.database.then_some("databases.update"))
                    .chain(has.file.then_some("volumes.update"))
                    .chain(has.plan.then_some("backups.delete"))
                    // Or somebody could take the project with them before their last day.
                    .chain([GIVE_ACCESS]);
                let new = ["projects.create", "services.create", "env_vars.create"]
                    .into_iter()
                    .chain(has.database.then_some("databases.create"))
                    .chain(has.domain.then_some("domains.create"))
                    .chain(has.volume.then_some("volumes.create"))
                    // The same as for making these in a service.
                    .chain((has.cron || has.rules).then_some(crons_area::IN_SERVICE))
                    .chain(has.database_cron.then_some(crons_area::IN_DATABASE));
                Ok(new
                    .map(|name| (name.to_owned(), to.clone()))
                    .chain(old.map(|name| (name.to_owned(), from.clone())))
                    .collect())
            }
        }
    };
}

fn whole_team(team_id: &str) -> Target {
    Target {
        team_id: team_id.to_owned(),
        project_id: None,
        environment_id: None,
        kind: "team",
        id: Some(team_id.to_owned()),
    }
}

/// What there is that takes a right of its own. What is in the bin comes along, so it counts.
#[derive(Default)]
struct Kinds {
    database: bool,
    domain: bool,
    /// Files that an app keeps, a config file too.
    volume: bool,
    /// A command that runs at set times.
    cron: bool,
    /// One that runs in a database.
    database_cron: bool,
    /// A password or another rule for the visitors of a site, or that it sleeps or restarts by
    /// itself.
    rules: bool,
    /// A config file.
    file: bool,
    /// A backup plan, which the move deletes.
    plan: bool,
}

async fn kinds_in(tx: &WriteTx, project_id: &str) -> Result<Kinds> {
    let db = &**tx;
    let services = found::services_of(db, project_id).await?;
    let ids = || services.iter().map(|one| &one.id);
    let is_database =
        |id: &str| services.iter().any(|one| one.id == id && one.kind == ServiceKind::Database);
    let mut has = Kinds {
        database: services.iter().any(|one| one.kind == ServiceKind::Database),
        ..Default::default()
    };
    // The folder of a database is a volume of its own, which nobody made as one.
    let volumes = volumes::Entity::find().filter(volumes::Column::ServiceId.is_in(ids()));
    for volume in volumes.all(db).await? {
        has.volume |= !is_database(&volume.service_id);
        has.file |= volume.kind == VolumeKind::File;
    }
    let crons = crons::Entity::find().filter(crons::Column::ServiceId.is_in(ids()));
    for cron in crons.all(db).await? {
        let database = cron.service_id.as_deref().is_some_and(is_database);
        has.database_cron |= database;
        has.cron |= !database;
    }
    let domain = domains::Entity::find().filter(domains::Column::ServiceId.is_in(ids()));
    has.domain = domain.one(db).await?.is_some();
    let plan = backup_plans::Entity::find().filter(backup_plans::Column::ServiceId.is_in(ids()));
    has.plan = plan.one(db).await?.is_some();
    // What a person chose for an app, each with this same right.
    let chosen = [
        "site_rules",
        "app_sleep",
        "self_heal",
        "deploy_times",
        "git_polls",
        "versions_kept",
        "note",
        "icon",
    ];
    let keys = ids().flat_map(|id| chosen.map(|name| format!("{name}:{id}")));
    let rules = settings::Entity::find().filter(settings::Column::Key.is_in(keys));
    has.rules = rules.one(db).await?.is_some();
    Ok(has)
}

/// Gives a project to another team, with everything in it. Nothing stops running.
#[derive(Debug, Serialize, Deserialize)]
pub struct MoveProject {
    pub project_id: String,
    pub team_id: String,
}

place!(MoveProject);
register_action!(MoveProject);

impl MoveProject {
    /// The change itself. The caller has made sure that nothing is in the way.
    async fn change(
        &self,
        cx: &Cx,
        tx: &WriteTx,
        project: &projects::Model,
        found: &Found,
    ) -> Result<()> {
        cut::all(cx, tx, found).await?;
        let taken = projects::Entity::find()
            .filter(projects::Column::TeamId.eq(&self.team_id))
            .filter(projects::Column::Slug.eq(&project.slug));
        let slug = match taken.one(&**tx).await? {
            None => project.slug.clone(),
            Some(_) => projects_area::free_slug(tx, &self.team_id, &project.name).await?,
        };
        let row = projects::ActiveModel {
            id: Set(project.id.clone()),
            team_id: Set(self.team_id.clone()),
            slug: Set(slug),
            ..Default::default()
        };
        row.update(&**tx).await?;
        for environment in found.environments_in_use() {
            limits::hold(tx, &environment.id, None).await?;
        }
        Ok(())
    }
}

async fn team_name(tx: &WriteTx, id: &str) -> Result<String> {
    let team = teams::Entity::find_by_id(id).one(&**tx).await?;
    Ok(team.ok_or_else(|| Error::not_found("team"))?.name)
}

#[async_trait]
impl Action for MoveProject {
    const NAME: &'static str = "team_moves.move";
    const PERMISSION: &'static str = "projects.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.project(tx).await.map(projects_area::target)
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.both_sides(tx).await
    }

    /// The values of env vars are only compared in `apply`, because nothing here can open them.
    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let project = self.project(tx).await?;
        if project.team_id == self.team_id {
            return Err(Error::conflict("The project already belongs to this team."));
        }
        let found = Found::all(tx, &project, &self.team_id).await?;
        if is_preparing(&**tx, &project.id).await? {
            return Err(Error::conflict(
                "The project is being prepared for the move. Wait until that is done.",
            ));
        }
        let mut blockers = found.blockers(tx).await?;
        blockers.extend(versions::blockers(&**tx, &found).await?);
        if !blockers.is_empty() {
            return Err(Error::conflict(blockers.join(" ")));
        }
        if !found.networks_to_renew(tx).await?.is_empty() {
            return Err(prepare_first());
        }
        let mut warnings = found.stays(tx).await?;
        warnings.extend(found.warnings(tx).await?);
        Ok(Change {
            before: describe(&project, &project.team_id, &team_name(tx, &project.team_id).await?),
            after: describe(&project, &self.team_id, &team_name(tx, &self.team_id).await?),
            warnings,
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let project = self.project(tx).await?;
        let found = Found::all(tx, &project, &self.team_id).await?;
        let problems = versions::problems(cx, &**tx, &found).await?;
        if !problems.is_empty() {
            return Err(Error::conflict(problems.join(" ")));
        }
        if !versions::to_remove(cx, &**tx, &project.id).await?.is_empty() {
            return Err(prepare_first());
        }
        self.change(cx, tx, &project, &found).await?;
        // The record of the change itself belongs to the old team. The new one learns that the
        // project came, but not from whom.
        let arrived = Change { after: json!({ "name": project.name }), ..Default::default() };
        let target = projects_area::target(self.project(tx).await?);
        let actor = Actor::system("team_moves");
        record_at(tx, cx.clock.now_ms(), &actor, "team_moves.arrived", &target, &arrived).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "project_id": project.id, "team_id": project.team_id }),
            expects: describe(&project, &self.team_id, &team_name(tx, &self.team_id).await?),
        };
        Ok((Ref { id: project.id }, undo))
    }
}

fn describe(project: &projects::Model, team_id: &str, team: &str) -> serde_json::Value {
    json!({ "name": project.name, "team_id": team_id, "team": team })
}

fn prepare_first() -> Error {
    Error::conflict(
        "Prepare the project first: something in it still gives away what belongs to this team.",
    )
}

/// Lets `engine` clean up what [`MoveProject`] cannot, while the project is still in the old team.
#[derive(Debug, Serialize, Deserialize)]
pub struct PrepareMove {
    pub project_id: String,
    pub team_id: String,
}

place!(PrepareMove);
register_action!(PrepareMove);

#[async_trait]
impl Action for PrepareMove {
    /// Also the name of the job's handler in `engine`. The payload has the `project_id` and the
    /// `team_id` that gets the project.
    const NAME: &'static str = "team_moves.prepare";
    const PERMISSION: &'static str = "projects.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        self.project(tx).await.map(projects_area::target)
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        self.both_sides(tx).await
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let project = self.project(tx).await?;
        if project.team_id == self.team_id {
            return Err(Error::conflict("The project already belongs to this team."));
        }
        if is_preparing(&**tx, &project.id).await? {
            return Err(Error::conflict("The project is already being prepared."));
        }
        let found = Found::all(tx, &project, &self.team_id).await?;
        let mut blockers = found.blockers(tx).await?;
        blockers.extend(versions::blockers(&**tx, &found).await?);
        if !blockers.is_empty() {
            return Err(Error::conflict(blockers.join(" ")));
        }
        let mut warnings = vec![
            "Earlier versions that hold values of this team are removed for good. Nobody can go \
             back to them."
                .to_owned(),
        ];
        if !found.networks_to_renew(tx).await?.is_empty() {
            warnings.push(
                "Everything in the project loses its connections for a moment, because it gets a \
                 new network."
                    .to_owned(),
            );
        }
        Ok(Change { after: json!({ "prepared": true }), warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let project = self.project(tx).await?;
        let found = Found::all(tx, &project, &self.team_id).await?;
        let versions = versions::to_remove(cx, &**tx, &project.id).await?.len();
        if Prepare::new(versions, found.networks_to_renew(tx).await?.len()).is_none() {
            return Err(Error::conflict("There is nothing to prepare."));
        }
        let job = NewJob {
            kind: JobKind::Update,
            payload: json!({
                "handler": Self::NAME,
                "project_id": self.project_id,
                "team_id": self.team_id,
            }),
            // It works on every server of the project.
            server_id: LOCAL_SERVER.to_owned(),
            group_key: Some(group(&self.project_id)),
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        let reason = "Deploy an earlier commit again to get its version back.".to_owned();
        Ok((Ref { id: self.project_id.clone() }, Undo::Impossible { reason }))
    }
}
