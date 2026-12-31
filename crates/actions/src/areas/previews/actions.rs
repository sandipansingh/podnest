use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{deploys, env_vars as vars, environments, jobs, previews, services, sources},
    kinds::{DeployState, DeployTrigger, EnvironmentKind, JobState, ScopeType, ServiceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder, sea_query::Expr,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    MOST_OPEN, Pull,
    state::{Details, all_details, clean_later, is_on, turn},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        deploys::{CreateDeploy, RUNNING, deploy_group, switch_group},
        env_vars, gate,
        git::{PushJob, enqueue},
        projects::{move_services, services_in},
        services::{Found, free_slug},
        site_rules,
        teams::limits,
    },
    register_action,
};

#[derive(Debug, Serialize)]
pub struct PreviewsState {
    pub on: bool,
}

/// Switches previews of pull requests on or off for a service. Off closes the open ones.
#[derive(Serialize, Deserialize)]
pub struct SetPreviews {
    pub service_id: String,
    pub on: bool,
}

register_action!(SetPreviews);

#[async_trait]
impl Action for SetPreviews {
    const NAME: &'static str = "previews.set";
    const PERMISSION: &'static str = "services.update";
    // On runs code from every branch with the app's secrets.
    const RISK: Risk = Risk::Risky;
    type Output = PreviewsState;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(Found::find_active(&**tx, &self.service_id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        if found.service.kind != ServiceKind::App {
            return Err(Error::conflict("Only apps can have previews."));
        }
        if found.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
        let before = is_on(&**tx, &self.service_id).await?;
        let open = open_ones(tx, &self.service_id).await?.len();
        let warning = match (before, self.on) {
            (false, true) => Some(
                "Everyone who can push to the repository can run code with the env vars of this \
                 app, on its real database too if the internet can reach that one. Set other \
                 values on the preview itself to prevent it. Pull requests from other repositories \
                 get none, and wait for your yes."
                    .to_owned(),
            ),
            (true, false) if open > 0 => Some(format!("Open previews that are removed: {open}.")),
            _ => None,
        };
        Ok(Change {
            before: json!({ "previews": before }),
            after: json!({ "previews": self.on }),
            warnings: warning.into_iter().collect(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(PreviewsState, Undo)> {
        let before = is_on(&**tx, &self.service_id).await?;
        turn(tx, &self.service_id, self.on).await?;
        if !self.on {
            for row in open_ones(tx, &self.service_id).await? {
                close(cx, tx, row, None).await?;
            }
        }
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "service_id": self.service_id, "on": before }),
            expects: json!({ "previews": self.on }),
        };
        Ok((PreviewsState { on: self.on }, undo))
    }
}

/// Makes the preview of a pull request, or brings it up to date. Only Podnest itself does this,
/// after a message from the Git host.
#[derive(Serialize, Deserialize)]
pub struct UpdatePreview {
    id: String,
    environment_id: String,
    copy_id: String,
    service_id: String,
    provider: String,
    pull: Pull,
}

impl UpdatePreview {
    pub fn new(service_id: impl Into<String>, provider: &str, pull: Pull) -> Self {
        Self {
            id: new_id("prv"),
            environment_id: new_id("env"),
            copy_id: new_id("svc"),
            service_id: service_id.into(),
            provider: provider.to_owned(),
            pull,
        }
    }

    fn number(&self) -> Result<i64> {
        self.pull.number.try_into().map_err(|_| Error::invalid("number", "It is too large."))
    }

    /// Nothing if its copy was removed from the bin for good.
    async fn existing(&self, tx: &WriteTx) -> Result<Option<Existing>> {
        let row = previews::Entity::find()
            .filter(previews::Column::ServiceId.eq(&*self.service_id))
            .filter(previews::Column::PullRequest.eq(self.number()?))
            .order_by_desc(previews::Column::Id);
        let Some(row) = row.one(&**tx).await? else { return Ok(None) };
        let details = Details::find(&**tx, &row.id).await?;
        match Found::find(&**tx, &details.copy_id).await {
            Ok(copy) => Ok(Some(Existing { row, details, copy })),
            Err(Error::NotFound { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

struct Existing {
    row: previews::Model,
    details: Details,
    copy: Found,
}

impl Existing {
    /// A person may also have put its parts into the bin.
    fn is_open(&self) -> bool {
        self.row.closed_at.is_none()
            && self.copy.service.deleted_at.is_none()
            && self.copy.place.is_active()
    }
}

register_action!(UpdatePreview);

#[async_trait]
impl Action for UpdatePreview {
    const NAME: &'static str = "previews.update";
    const PERMISSION: &'static str = "services.create";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let id = self.existing(tx).await?.map_or_else(|| self.id.clone(), |old| old.row.id);
        Ok(found.place.target("preview", id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = Found::find_active(&**tx, &self.service_id).await?;
        let preview = found.place.environment.kind == EnvironmentKind::Preview;
        if found.service.kind != ServiceKind::App || preview {
            return Err(Error::conflict("Only apps can have previews."));
        }
        if !is_on(&**tx, &self.service_id).await? {
            return Err(Error::conflict("Previews are switched off for this app."));
        }
        let number = self.number()?;
        let existing = self.existing(tx).await?;
        let is_open = existing.as_ref().is_some_and(Existing::is_open);
        let mut before = None;
        if let Some(Existing { details, .. }) = existing {
            // The host's messages can arrive in the wrong order.
            let old = |(last, now)| now < last || (now == last && !is_open);
            if details.changed_at.zip(self.pull.changed_at).is_some_and(old) {
                return Err(Error::conflict("A newer message about it was already here."));
            }
            before = is_open.then_some(details.commit);
        }
        if !is_open {
            // Strangers have places of their own, so they cannot take those of the team.
            free_place(tx, &self.service_id, number, self.pull.from_fork).await?;
        }
        Ok(Change {
            before: json!({ "commit": before }),
            after: json!({
                "pull_request": self.pull.number,
                "title": short(&self.pull.title),
                "repo": self.pull.repo,
                "branch": self.pull.branch,
                "commit": self.pull.commit,
                "from_fork": self.pull.from_fork,
            }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let original = Found::find_active(&**tx, &self.service_id).await?;
        let (row, mut details, added, again) = match self.existing(tx).await? {
            Some(old) => {
                let again = !old.is_open();
                if again {
                    bring_back(cx, tx, &old.copy, &old.row).await?;
                }
                (old.row, old.details, again, again)
            }
            None => (self.create(tx, &original).await?, self.details(), true, false),
        };
        // Once a fork, always a fork.
        details.from_fork |= self.pull.from_fork;
        details.title = short(&self.pull.title);
        details.commit.clone_from(&self.pull.commit);
        details.author = self.pull.author.as_deref().map(short);
        details.from_repo = self.pull.from_repo.as_deref().map(short);
        details.changed_at = self.pull.changed_at.or(details.changed_at);
        details.save(tx, &row.id).await?;
        let (id, environment_id) = (row.id.clone(), row.environment_id.clone());
        let mut row = row.into_active_model();
        row.branch = Set(self.pull.branch.clone());
        row.update(&**tx).await?;

        let branch = if details.from_fork {
            // Never set for the other hosts, so approving can say that it does not work there.
            fork_branch(&self.provider, self.pull.number).unwrap_or_default()
        } else {
            self.pull.branch.clone()
        };
        let grows = follow(cx, tx, &original, &details, &branch).await?;
        if added || grows {
            limits::hold(tx, &environment_id, Some(&details.copy_id)).await?;
        }
        if details.from_fork {
            // Nothing is built until a person approves it.
        } else if again {
            // Its old versions are gone, so it is built also if nothing has changed.
            deploy(cx, tx, &details.copy_id).await?;
        } else {
            let push = PushJob {
                service_id: details.copy_id.clone(),
                branch: Some(branch),
                commit: Some(self.pull.commit.clone()),
                message: Some(details.title.clone()),
                tries: 0,
            };
            enqueue(tx, &original.service.server_id, &push, cx.clock.now_ms()).await?;
        }
        let reason = "Close the preview or the pull request instead.".to_owned();
        Ok((Ref { id }, Undo::Impossible { reason }))
    }
}

impl UpdatePreview {
    fn details(&self) -> Details {
        Details { copy_id: self.copy_id.clone(), ..Default::default() }
    }

    async fn create(&self, tx: &WriteTx, original: &Found) -> Result<previews::Model> {
        let (service, project) = (&original.service, &original.place.project);
        // What is left of one whose copy is gone.
        previews::Entity::delete_many()
            .filter(previews::Column::ServiceId.eq(&service.id))
            .filter(previews::Column::PullRequest.eq(self.number()?))
            .exec(&**tx)
            .await?;
        let number = self.pull.number;
        let name = free_name(tx, &project.id, &service.name, number, "").await?;
        environments::Entity::insert(environments::ActiveModel {
            id: Set(self.environment_id.clone()),
            project_id: Set(project.id.clone()),
            name: Set(name),
            kind: Set(EnvironmentKind::Preview),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        services::Entity::insert(services::ActiveModel {
            id: Set(self.copy_id.clone()),
            environment_id: Set(self.environment_id.clone()),
            server_id: Set(service.server_id.clone()),
            kind: Set(service.kind),
            name: Set(service.name.clone()),
            slug: Set(free_slug(tx, &format!("{}-pr-{number}", service.slug)).await?),
            settings: Set(one_copy(&service.settings)),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let row = previews::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(service.id.clone()),
            environment_id: Set(self.environment_id.clone()),
            pull_request: Set(self.number()?),
            branch: Set(self.pull.branch.clone()),
            closed_at: Set(None),
        };
        Ok(row.insert(&**tx).await?)
    }
}

/// Lets a preview run the newest commit of a fork.
#[derive(Serialize, Deserialize)]
pub struct ApprovePreview {
    pub id: String,
    /// The one the person looked at. A newer one has to be approved again.
    pub commit_sha: String,
    /// The person or key that said yes.
    pub actor_id: Option<String>,
}

register_action!(ApprovePreview);

#[async_trait]
impl Action for ApprovePreview {
    const NAME: &'static str = "previews.approve";
    // It decides what code runs, like changing the source of a service.
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (row, found) = find(tx, &self.id).await?;
        Ok(found.place.target("preview", row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, _) = find(tx, &self.id).await?;
        let details = Details::find(&**tx, &row.id).await?;
        if row.closed_at.is_some() {
            return Err(Error::conflict("This preview is closed."));
        }
        if !details.needs_approval() {
            return Err(Error::conflict("This preview does not wait for an approval."));
        }
        if details.commit != self.commit_sha {
            let message = "The pull request has a newer commit. Look at that one first.";
            return Err(Error::conflict(message));
        }
        if details.approved.is_none() {
            free_place(tx, &row.service_id, row.pull_request, false).await?;
        }
        let source = sources::Entity::find()
            .filter(sources::Column::ServiceId.eq(&details.copy_id))
            .one(&**tx)
            .await?;
        if source.and_then(|source| source.branch).is_none_or(|branch| branch.is_empty()) {
            return Err(Error::conflict(
                "This Git host does not give out the code of forks here. Push the branch to the \
                 repository itself to get a preview.",
            ));
        }
        Ok(Change {
            before: json!({ "approved": details.approved }),
            after: json!({
                "approved": self.commit_sha,
                "pull_request": row.pull_request,
                "title": details.title,
                "author": details.author,
                "from_repo": details.from_repo,
            }),
            warnings: vec![
                "Code from another repository runs on your server. It gets no env vars of the app."
                    .to_owned(),
            ],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let mut details = Details::find(&**tx, &self.id).await?;
        details.approved = Some(self.commit_sha.clone());
        details.save(tx, &self.id).await?;
        let mut action = CreateDeploy::new(&details.copy_id, details.approved.clone());
        action.actor_id.clone_from(&self.actor_id);
        action.apply(cx, tx).await?;
        let reason = "It is already being built. Close the preview instead.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Removes a preview from the server. The next push to the pull request makes it again.
#[derive(Serialize, Deserialize)]
pub struct ClosePreview {
    pub id: String,
    /// When the pull request was closed, by the host's clock. Empty if a person closes the preview.
    pub changed_at: Option<i64>,
}

register_action!(ClosePreview);

#[async_trait]
impl Action for ClosePreview {
    const NAME: &'static str = "previews.close";
    const PERMISSION: &'static str = "services.delete";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let (row, found) = find(tx, &self.id).await?;
        Ok(found.place.target("preview", row.id))
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let (row, _) = find(tx, &self.id).await?;
        if row.closed_at.is_some() {
            return Err(Error::conflict("This preview is already closed."));
        }
        let last = Details::find(&**tx, &row.id).await?.changed_at;
        if last.zip(self.changed_at).is_some_and(|(last, now)| now < last) {
            return Err(Error::conflict("A newer message about it was already here."));
        }
        let shown = |closed: bool| json!({ "pull_request": row.pull_request, "closed": closed });
        Ok(Change {
            before: shown(false),
            after: shown(true),
            warnings: vec!["Its address stops, and what it saved is removed.".to_owned()],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, _) = find(tx, &self.id).await?;
        close(cx, tx, row, self.changed_at).await?;
        let reason = "The next push to the pull request makes it again.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// A preview and the app it belongs to, which may be in the bin.
async fn find(tx: &WriteTx, id: &str) -> Result<(previews::Model, Found)> {
    let missing = || Error::not_found("preview");
    let row = previews::Entity::find_by_id(id).one(&**tx).await?.ok_or_else(missing)?;
    let found = Found::find(&**tx, &row.service_id).await.map_err(|_| missing())?;
    Ok((row, found))
}

async fn open_ones(tx: &WriteTx, service_id: &str) -> Result<Vec<previews::Model>> {
    let rows = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(service_id))
        .filter(previews::Column::ClosedAt.is_null());
    Ok(rows.all(&**tx).await?)
}

/// Fails if an app has as many other previews as it may have. Those that wait for a first approval
/// are counted by themselves.
async fn free_place(tx: &WriteTx, service_id: &str, number: i64, waiting: bool) -> Result<()> {
    let rows = open_ones(tx, service_id).await?;
    let details = all_details(&**tx, rows.iter().map(|row| &*row.id)).await?;
    let waits = |row: &previews::Model| {
        details.get(&row.id).is_some_and(|one| one.from_fork && one.approved.is_none())
    };
    let others =
        rows.iter().filter(|row| row.pull_request != number && waits(row) == waiting).count();
    if others < MOST_OPEN {
        return Ok(());
    }
    Err(Error::conflict(if waiting {
        format!("{MOST_OPEN} pull requests from other repositories already wait for an approval.")
    } else {
        format!("This app already has {MOST_OPEN} previews. Close one first.")
    }))
}

async fn close(cx: &Cx, tx: &WriteTx, row: previews::Model, changed_at: Option<i64>) -> Result<()> {
    let now = cx.clock.now_ms();
    let mut details = Details::find(&**tx, &row.id).await?;
    let copy = &details.copy_id;
    deploys::Entity::update_many()
        .col_expr(deploys::Column::State, Expr::value(DeployState::Canceled))
        .col_expr(deploys::Column::Reason, Expr::value("The preview was closed."))
        .filter(deploys::Column::ServiceId.eq(copy))
        .filter(deploys::Column::State.is_in(RUNNING))
        .exec(&**tx)
        .await?;
    // A running build learns it with its next heartbeat, and removes what it made.
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
        .filter(jobs::Column::GroupKey.is_in([deploy_group(copy), switch_group(copy)]))
        .filter(jobs::Column::State.is_in([JobState::Waiting, JobState::Running]))
        .exec(&**tx)
        .await?;
    // Its images go away, so nothing may try to start this version again.
    services::Entity::update_many()
        .col_expr(services::Column::LiveDeployId, Expr::value(None::<String>))
        .filter(services::Column::Id.eq(copy))
        .exec(&**tx)
        .await?;
    move_services(cx, tx, services_in([&*row.environment_id]), None, Some(now)).await?;
    environments::Entity::update_many()
        .col_expr(environments::Column::DeletedAt, Expr::value(now))
        .filter(environments::Column::Id.eq(&row.environment_id))
        .filter(environments::Column::DeletedAt.is_null())
        .exec(&**tx)
        .await?;
    clean_later(cx, tx, &row.id, copy).await?;
    details.changed_at = changed_at.or(details.changed_at);
    // Or a stranger could undo what a person closed, by opening the pull request again.
    details.approved = None;
    details.save(tx, &row.id).await?;
    let mut row = row.into_active_model();
    row.closed_at = Set(Some(now));
    row.update(&**tx).await?;
    Ok(())
}

/// Takes a closed preview out of the bin, so that it has the same address again.
async fn bring_back(cx: &Cx, tx: &WriteTx, copy: &Found, row: &previews::Model) -> Result<()> {
    let environment = copy.place.environment.clone();
    move_services(cx, tx, services_in([&*environment.id]), environment.deleted_at, None).await?;
    let mut service = copy.service.clone().into_active_model();
    service.deleted_at = Set(None);
    service.auto_deploy_paused_at = Set(None);
    service.update(&**tx).await?;
    let name =
        free_name(tx, &copy.place.project.id, &copy.service.name, pr(row), &environment.id).await?;
    let mut environment = environment.into_active_model();
    environment.deleted_at = Set(None);
    environment.name = Set(name);
    environment.update(&**tx).await?;
    let mut row = row.clone().into_active_model();
    row.closed_at = Set(None);
    row.update(&**tx).await?;
    Ok(())
}

fn pr(row: &previews::Model) -> u64 {
    row.pull_request.try_into().unwrap_or_default()
}

/// A preview has few visitors, and strangers can open many of them.
fn one_copy(settings: &Json) -> Json {
    let mut settings = settings.clone();
    if settings.0.get("copies").is_some() {
        settings.0["copies"] = json!(1);
    }
    settings
}

/// Gives the copy what its original has now: source, settings, login gate, site rules and env vars. Says
/// whether it may use more than before.
async fn follow(
    cx: &Cx,
    tx: &WriteTx,
    original: &Found,
    details: &Details,
    branch: &str,
) -> Result<bool> {
    let from = &original.service;
    let copy = Found::find_active(&**tx, &details.copy_id).await?;
    let settings = one_copy(&from.settings);
    let grows = limits::grows(&copy.service.settings.0, &settings.0);
    let mut service = copy.service.clone().into_active_model();
    service.settings = Set(settings);
    service.update(&**tx).await?;

    // Never off by itself: a person may have switched it on only for the preview.
    if gate::is_on(&**tx, &from.id).await? {
        gate::save(tx, &copy.service.id, true).await?;
    }
    site_rules::copy(cx, tx, &from.id, &copy.service.id).await?;

    let source = sources::Entity::find()
        .filter(sources::Column::ServiceId.eq(&from.id))
        .one(&**tx)
        .await?
        .ok_or_else(|| Error::conflict("The app has no source any more."))?;
    sources::Entity::delete_many()
        .filter(sources::Column::ServiceId.eq(&copy.service.id))
        .exec(&**tx)
        .await?;
    let mut source = source.into_active_model();
    source.id = Set(new_id("src"));
    source.service_id = Set(copy.service.id.clone());
    source.branch = Set(Some(branch.to_owned()));
    source.tag_pattern = Set(None);
    sources::Entity::insert(source).exec_without_returning(&**tx).await?;

    // They belong to the environment, so what a person sets on the copy itself wins and stays.
    let environment_id = &copy.place.environment.id;
    vars::Entity::delete_many()
        .filter(vars::Column::ScopeType.eq(ScopeType::Environment))
        .filter(vars::Column::ScopeId.eq(environment_id))
        .exec(&**tx)
        .await?;
    if details.from_fork {
        return Ok(grows);
    }
    let mut all = vars_of(tx, ScopeType::Environment, &original.place.environment.id).await?;
    let own = vars_of(tx, ScopeType::Service, &from.id).await?;
    all.retain(|var| own.iter().all(|own| own.name != var.name));
    all.extend(own);
    for var in all {
        let id = new_id("var");
        let value = env_vars::open(cx, &var)?;
        let value = value.as_ref().map_or("", Secret::expose);
        let sealed = cx.secrets.seal(value.as_bytes(), &env_vars::place(&id))?;
        let row = vars::ActiveModel {
            id: Set(id),
            scope_type: Set(ScopeType::Environment),
            scope_id: Set(environment_id.clone()),
            name: Set(var.name),
            value_sealed: Set(sealed.into()),
            secret: Set(var.secret),
            build_time: Set(var.build_time),
            connection_id: Set(var.connection_id),
            store_path: Set(var.store_path),
        };
        vars::Entity::insert(row).exec_without_returning(&**tx).await?;
    }
    Ok(grows)
}

async fn vars_of(tx: &WriteTx, scope: ScopeType, id: &str) -> Result<Vec<vars::Model>> {
    let rows = vars::Entity::find()
        .filter(vars::Column::ScopeType.eq(scope))
        .filter(vars::Column::ScopeId.eq(id));
    Ok(rows.all(&**tx).await?)
}

async fn deploy(cx: &Cx, tx: &WriteTx, copy_id: &str) -> Result<()> {
    let mut action = CreateDeploy::new(copy_id, None);
    action.trigger = DeployTrigger::Push;
    action.apply(cx, tx).await.map(drop)
}

/// Where a host keeps the commits of a pull request, under the address of the original repository.
fn fork_branch(provider: &str, number: u64) -> Option<String> {
    match provider {
        "github" | "gitea" | "forgejo" => Some(format!("refs/pull/{number}/head")),
        "gitlab" => Some(format!("refs/merge-requests/{number}/head")),
        _ => None,
    }
}

/// Such as `Shop PR 12`.
async fn free_name(
    tx: &WriteTx,
    project_id: &str,
    service: &str,
    number: u64,
    own_id: &str,
) -> Result<String> {
    let others = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project_id))
        .filter(environments::Column::DeletedAt.is_null())
        .filter(environments::Column::Id.ne(own_id))
        .all(&**tx)
        .await?;
    let start: String = service.chars().take(150).collect();
    let first = clean_name(&format!("{start} PR {number}"))?;
    let taken = |name: &str| others.iter().any(|o| o.name.to_lowercase() == name.to_lowercase());
    let mut name = first.clone();
    let mut count = 2;
    while taken(&name) {
        name = format!("{first} ({count})");
        count += 1;
    }
    Ok(name)
}

/// Text that a stranger wrote.
fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}
