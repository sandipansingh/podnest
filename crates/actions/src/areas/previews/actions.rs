use std::cmp::Reverse;

use async_trait::async_trait;
use podnest_core::{Error, Result, Secret, clean_name, new_id};
use podnest_db::{
    WriteTx,
    entities::{connections, env_vars as vars, environments, jobs, previews, services, sources},
    kinds::{DeployTrigger, EnvironmentKind, JobState, ScopeType, ServiceKind, SourceKind},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, IntoActiveModel,
        QueryFilter, sea_query::Expr,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    MOST_OPEN, Pull,
    data::{self, Swap},
    files,
    pulls::running,
    refused,
    state::{Branches, Details, OF_BRANCH, Wanted, all_details, clean_later},
    vars::preview_vars,
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        compose::StackSettings,
        deploy_keys,
        deploys::{CreateDeploy, switch_group, with_tag},
        env_vars, gate,
        git::{PushJob, enqueue},
        projects::{move_services, services_in, stop_deploys},
        repo_ids,
        services::{Found, SourceSpec, free_slug},
        site_rules,
        teams::limits,
    },
    register_action,
};

#[derive(Debug, Serialize)]
pub struct PreviewsState {
    pub on: bool,
    pub branches: Branches,
    pub comments: bool,
    pub only_touched: bool,
    pub label: Option<String>,
    pub any_base: bool,
}

/// Says what of a service gets previews. What is empty stays as it is. Open previews that are no
/// longer wanted are closed.
#[derive(Serialize, Deserialize)]
pub struct SetPreviews {
    pub service_id: String,
    /// For each pull request.
    pub on: Option<bool>,
    pub branches: Option<Branches>,
    /// Whether a comment on each pull request says where its preview is.
    #[serde(default)]
    pub comments: Option<bool>,
    /// Whether a pull request has to change something in the folders that the app watches.
    #[serde(default)]
    pub only_touched: Option<bool>,
    /// Only pull requests with this label. An empty text means all of them.
    #[serde(default)]
    pub label: Option<String>,
    /// Also pull requests into other branches than the one of the app.
    #[serde(default)]
    pub any_base: Option<bool>,
}

impl SetPreviews {
    pub fn of_pulls(service_id: impl Into<String>, on: bool) -> Self {
        Self { on: Some(on), ..Self::none(service_id) }
    }

    pub fn of_branches(service_id: impl Into<String>, branches: Branches) -> Self {
        Self { branches: Some(branches), ..Self::none(service_id) }
    }

    pub fn of_touched(service_id: impl Into<String>, only_touched: bool) -> Self {
        Self { only_touched: Some(only_touched), ..Self::none(service_id) }
    }

    pub fn of_label(service_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { label: Some(label.into()), ..Self::none(service_id) }
    }

    pub fn of_any_base(service_id: impl Into<String>, any_base: bool) -> Self {
        Self { any_base: Some(any_base), ..Self::none(service_id) }
    }

    fn none(service_id: impl Into<String>) -> Self {
        Self {
            service_id: service_id.into(),
            on: None,
            branches: None,
            comments: None,
            only_touched: None,
            label: None,
            any_base: None,
        }
    }

    fn after(&self, before: &Wanted) -> Result<Wanted> {
        let mut after = before.clone();
        after.pulls = self.on.unwrap_or(before.pulls);
        after.comments = self.comments.unwrap_or(before.comments);
        after.only_touched = self.only_touched.unwrap_or(before.only_touched);
        after.any_base = self.any_base.unwrap_or(before.any_base);
        if let Some(label) = &self.label {
            let label = label.trim();
            if label.chars().count() > LONGEST_LABEL || label.chars().any(char::is_control) {
                let message = "A label has at most 255 characters, in one line.";
                return Err(Error::invalid("label", message));
            }
            after.label = (!label.is_empty()).then(|| label.to_owned());
        }
        if let Some(new) = &self.branches {
            after.branches = new.clone();
            for name in &mut after.branches.names {
                *name = name.trim().to_owned();
                let length = name.chars().count();
                if length == 0 || length > LONGEST_PATTERN || name.chars().any(char::is_control) {
                    let message = "Each branch name needs 1 to 200 characters.";
                    return Err(Error::invalid("names", message));
                }
            }
            if after.branches.names.len() > MOST_PATTERNS {
                return Err(Error::invalid("names", "Give at most 20 branch names."));
            }
            if !(1..=MOST_OPEN).contains(&new.most) {
                let message = format!("Choose a number from 1 to {MOST_OPEN}.");
                return Err(Error::invalid("most", message));
            }
        }
        Ok(after)
    }
}

/// Nothing is wrong then, and nobody has to do anything.
pub(super) const OLD_NEWS: &str = "A newer message about it was already here.";
const MOST_PATTERNS: usize = 20;
const LONGEST_PATTERN: usize = 200;
/// As at GitLab. Other hosts allow less.
const LONGEST_LABEL: usize = 255;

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
        can_have(tx, &found.service).await?;
        if found.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
        let before = Wanted::read(&**tx, &self.service_id).await?;
        let after = self.after(&before)?;
        let mut warnings = Vec::new();
        if (after.pulls && !before.pulls) || (after.branches.on && !before.branches.on) {
            warnings.push(
                "Everyone who can push to the repository can run code with the env vars and \
                 config files of this app, on its real database too if the internet can reach that one. Set other \
                 values on the preview itself to prevent it. Pull requests from other repositories \
                 get none, and wait for your yes."
                    .to_owned(),
            );
        }
        let open = open_with_details(tx, &self.service_id).await?;
        let gone = open.iter().filter(|(row, details)| !after.keeps(row, details)).count();
        if gone > 0 {
            warnings.push(format!("Open previews that are removed: {gone}."));
        }
        if after.label.is_some() && after.label != before.label {
            if no_labels(tx, &self.service_id).await? {
                return Err(Error::conflict(
                    "This Git host does not tell Podnest about labels. GitHub, GitLab, Gitea and \
                     Forgejo do.",
                ));
            }
            if !open.is_empty() {
                let message = "Open previews stay until something changes on their pull request.";
                warnings.push(message.to_owned());
            }
        }
        Ok(Change { before: json!(before), after: json!(after), warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(PreviewsState, Undo)> {
        let before = Wanted::read(&**tx, &self.service_id).await?;
        let after = self.after(&before)?;
        after.save(tx, &self.service_id).await?;
        for (row, details) in open_with_details(tx, &self.service_id).await? {
            if !after.keeps(&row, &details) {
                close(cx, tx, row, None).await?;
            }
        }
        let back = Self {
            service_id: self.service_id.clone(),
            on: Some(before.pulls),
            branches: Some(before.branches),
            comments: Some(before.comments),
            only_touched: Some(before.only_touched),
            label: Some(before.label.unwrap_or_default()),
            any_base: Some(before.any_base),
        };
        let undo = Undo::Run { action: Self::NAME, args: json!(back), expects: json!(after) };
        if !after.pulls {
            refused::forget_all(tx, &self.service_id).await?;
        }
        let Wanted { pulls: on, branches, comments, only_touched, label, any_base } = after;
        Ok((PreviewsState { on, branches, comments, only_touched, label, any_base }, undo))
    }
}

/// Makes the preview of a pull request or branch, or brings it up to date. Only Podnest itself does
/// this, after a message from the Git host.
#[derive(Serialize, Deserialize)]
pub struct UpdatePreview {
    id: String,
    environment_id: String,
    copy_id: String,
    service_id: String,
    provider: String,
    pull: Pull,
    /// Whether a person asked for it.
    #[serde(default)]
    asked: bool,
    /// See [`Details::tag`] and [`Details::until`].
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    until: Option<i64>,
    /// The job that looked at it before. What arrived since then wins.
    #[serde(default)]
    look: Option<String>,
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
            asked: false,
            tag: None,
            until: None,
            look: None,
        }
    }

    /// For an image that was made from a pull request.
    pub(super) fn of_image(service_id: &str, tag: &str, number: u64, until: i64) -> Self {
        let mut update = Self::of_branch(service_id, "", "", "", tag);
        update.pull.number = number;
        Self { tag: Some(tag.to_owned()), until: Some(until), ..update }.asked(true)
    }

    pub(super) fn after_look(self, job_id: &str) -> Self {
        Self { look: Some(job_id.to_owned()), ..self }
    }

    /// For a branch without a pull request. `title` is the message of its newest commit.
    pub fn of_branch(
        service_id: impl Into<String>,
        repo: &str,
        branch: &str,
        commit: &str,
        title: &str,
    ) -> Self {
        let pull = Pull {
            repo: repo.to_owned(),
            number: 0,
            title: title.to_owned(),
            branch: branch.to_owned(),
            commit: commit.to_owned(),
            into: String::new(),
            from_fork: false,
            open: true,
            author: None,
            from_repo: None,
            changed_at: None,
            labels: None,
            relabeled: false,
            main: None,
        };
        // The host matters only for forks.
        Self::new(service_id, "", pull)
    }

    /// It is made and stays although the app wants no previews like it.
    #[must_use]
    pub fn asked(mut self, asked: bool) -> Self {
        self.asked = asked;
        self
    }

    /// The row of this pull request or branch, open or not.
    fn own_rows(&self) -> Result<Condition> {
        let number = self.number()?;
        let rows = Condition::all()
            .add(previews::Column::ServiceId.eq(&*self.service_id))
            .add(previews::Column::PullRequest.eq(number));
        let branch = (number == OF_BRANCH).then(|| previews::Column::Branch.eq(&*self.pull.branch));
        Ok(rows.add_option(branch))
    }

    fn number(&self) -> Result<i64> {
        self.pull.number.try_into().map_err(|_| Error::invalid("number", "It is too large."))
    }

    /// The preview to go on with, which can also be the one that the same code had until now: a
    /// pull request takes over the preview of its branch, and the branch the one of its closed pull
    /// request. So what a person set on it stays. Nothing if no copy is left.
    async fn existing(&self, tx: &WriteTx) -> Result<Option<Existing>> {
        let number = self.number()?;
        let mut same = Condition::any().add(self.own_rows()?);
        if !self.pull.from_fork {
            let mut of_code = Condition::all()
                .add(previews::Column::ServiceId.eq(&*self.service_id))
                .add(previews::Column::Branch.eq(&*self.pull.branch));
            of_code = of_code.add(if number == OF_BRANCH {
                previews::Column::ClosedAt.is_not_null()
            } else {
                previews::Column::PullRequest.eq(OF_BRANCH)
            });
            same = same.add(of_code);
        }
        let mut found = Vec::new();
        for row in previews::Entity::find().filter(same).all(&**tx).await? {
            let details = Details::find(&**tx, &row.id).await?;
            if self.tag.is_some() && details.from_fork {
                // From before the app ran an image. Once a fork, always a fork.
                if row.closed_at.is_none() {
                    return Err(Error::conflict(
                        "This pull request has a preview of code from another repository. Remove \
                         that one first.",
                    ));
                }
                continue;
            }
            // Nothing of a fork may come near the env vars, so it is no other one's preview, and
            // what was a fork once stays one.
            if !details.from_fork || row.pull_request == number {
                found.push((row, details));
            }
        }
        found.sort_by_key(|(row, details)| {
            let (open, own) = (row.closed_at.is_none(), row.pull_request == number);
            Reverse((details.from_fork, open, open && own, row.closed_at))
        });
        for (row, details) in found {
            match Found::find(&**tx, &details.copy_id).await {
                Ok(copy) => return Ok(Some(Existing { row, details, copy })),
                Err(Error::NotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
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
        can_have(tx, &found.service).await?;
        if found.place.environment.kind == EnvironmentKind::Preview {
            return Err(Error::conflict("This is a preview itself."));
        }
        if let Some(job_id) = &self.look
            && running(tx, job_id).await?.is_none()
        {
            return Err(Error::conflict(OLD_NEWS));
        }
        let wanted = Wanted::read(&**tx, &self.service_id).await?;
        let (number, branch) = (self.number()?, &self.pull.branch);
        let of_branch = number == OF_BRANCH;
        let existing = self.existing(tx).await?;
        let is_open = existing.as_ref().is_some_and(Existing::is_open);
        let asked = self.asked || (is_open && existing.as_ref().is_some_and(|it| it.details.asked));
        if !asked && !if of_branch { wanted.branches.take(branch) } else { wanted.pulls } {
            return Err(Error::conflict("Previews are switched off for this app."));
        }
        if of_branch && of_same_code(tx, &self.service_id, branch, false).await?.is_some() {
            return Err(Error::conflict("Its pull request already has a preview."));
        }
        let mut before = None;
        if let Some(Existing { details, .. }) = existing {
            // The host's messages can arrive in the wrong order.
            let old = |(last, now)| now < last || (now == last && !is_open);
            if details.changed_at.zip(self.pull.changed_at).is_some_and(old) {
                return Err(Error::conflict(OLD_NEWS));
            }
            before = is_open.then_some(details.commit);
        }
        if !is_open {
            // Strangers have places of their own, so they cannot take those of the team.
            let most = (of_branch && !asked).then_some(wanted.branches.most);
            let own = |row: &previews::Model| row.pull_request == number && !of_branch;
            free_place(tx, &self.service_id, own, self.pull.from_fork, most).await?;
        }
        Ok(Change {
            before: json!({ "commit": before }),
            after: json!({
                "pull_request": (!of_branch).then_some(number),
                "title": short(&self.pull.title),
                "repo": self.pull.repo,
                "branch": self.pull.branch,
                "commit": self.pull.commit,
                "from_fork": self.pull.from_fork,
                "tag": self.tag,
            }),
            warnings: Vec::new(),
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let original = Found::find_active(&**tx, &self.service_id).await?;
        let (row, mut details, added, again) = match self.existing(tx).await? {
            Some(mut old) => {
                let again = !old.is_open();
                self.take_over(tx, &mut old.row).await?;
                if again {
                    bring_back(cx, tx, &old.copy, &old.row).await?;
                }
                (old.row, old.details, again, again)
            }
            None => (self.create(tx, &original).await?, self.details(), true, false),
        };
        // Once a fork, always a fork.
        details.from_fork |= self.pull.from_fork;
        details.asked |= self.asked;
        details.tag.clone_from(&self.tag);
        details.until = self.until;
        details.title = short(&self.pull.title);
        details.commit.clone_from(&self.pull.commit);
        details.author = self.pull.author.as_deref().map(short);
        details.from_repo = self.pull.from_repo.as_deref().map(short);
        details.changed_at = self.pull.changed_at.or(details.changed_at);
        details.save(tx, &row.id).await?;
        let (id, environment_id) = (row.id.clone(), row.environment_id.clone());

        let branch = if details.from_fork {
            // Never set for the other hosts, so approving can say that it does not work there.
            fork_branch(&self.provider, self.pull.number).unwrap_or_default()
        } else {
            self.pull.branch.clone()
        };
        let ready = data::prepare(cx, tx, &original, &details, added).await?;
        let grows = follow(cx, tx, &original, &details, &branch).await?;
        if self.number()? != OF_BRANCH && !details.from_fork {
            // Two copies of the same code help nobody.
            let old = of_same_code(tx, &self.service_id, &self.pull.branch, true).await?;
            if let Some(old) = old {
                close(cx, tx, old, None).await?;
            }
        }
        if added || grows {
            limits::hold(tx, &environment_id, Some(&details.copy_id)).await?;
        }
        if details.from_fork {
            // Nothing is built until a person approves it.
        } else if !ready {
            // It is deployed when its data is there.
        } else if again || self.tag.is_some() {
            // Its old versions are gone, or the same tag can be a newer image. So it is deployed also
            // if nothing has changed.
            deploy(cx, tx, &details.copy_id).await?;
        } else {
            let push = PushJob {
                service_id: details.copy_id.clone(),
                branch: Some(branch),
                commit: Some(self.pull.commit.clone()),
                message: Some(details.title.clone()),
                ..Default::default()
            };
            enqueue(tx, &original.service.server_id, &push, cx.clock.now_ms()).await?;
        }
        let reason = "Close the preview or the pull request instead.".to_owned();
        Ok((Ref { id }, Undo::Impossible { reason }))
    }
}

impl UpdatePreview {
    /// Makes it the preview of this pull request or branch.
    async fn take_over(&self, tx: &WriteTx, row: &mut previews::Model) -> Result<()> {
        let number = self.number()?;
        if row.pull_request != number && number != OF_BRANCH {
            // A pull request has one. What it had before belongs to the branch again.
            previews::Entity::update_many()
                .col_expr(previews::Column::PullRequest, Expr::value(OF_BRANCH))
                .filter(self.own_rows()?)
                .exec(&**tx)
                .await?;
        }
        let mut new = row.clone().into_active_model();
        new.pull_request = Set(number);
        new.branch = Set(self.pull.branch.clone());
        *row = new.update(&**tx).await?;
        Ok(())
    }

    fn details(&self) -> Details {
        Details { copy_id: self.copy_id.clone(), ..Default::default() }
    }

    async fn create(&self, tx: &WriteTx, original: &Found) -> Result<previews::Model> {
        let (service, project) = (&original.service, &original.place.project);
        // What is left of one whose copy is gone.
        previews::Entity::delete_many().filter(self.own_rows()?).exec(&**tx).await?;
        let (number, branch) = (self.number()?, &self.pull.branch);
        let name = free_name(tx, &project.id, &service.name, number, branch, "").await?;
        let end =
            if number == OF_BRANCH { format!("git-{branch}") } else { format!("pr-{number}") };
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
            slug: Set(free_slug(tx, &format!("{}-{end}", service.slug)).await?),
            settings: Set(settings_of(service, None, self.pull.from_fork)?),
            ..Default::default()
        })
        .exec_without_returning(&**tx)
        .await?;
        let row = previews::ActiveModel {
            id: Set(self.id.clone()),
            service_id: Set(service.id.clone()),
            environment_id: Set(self.environment_id.clone()),
            pull_request: Set(number),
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
            let own = |other: &previews::Model| other.id == row.id;
            free_place(tx, &row.service_id, own, false, None).await?;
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

/// Removes a preview from the server. The next push to the pull request or branch makes it again.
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
        let number = (row.pull_request != OF_BRANCH).then_some(row.pull_request);
        let shown = |closed: bool| json!({ "pull_request": number, "branch": row.branch, "closed": closed });
        Ok(Change {
            before: shown(false),
            after: shown(true),
            warnings: vec!["Its address stops, and what it saved is removed.".to_owned()],
        })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let (row, _) = find(tx, &self.id).await?;
        let what = if row.pull_request == OF_BRANCH { "branch" } else { "pull request" };
        let of_image = Details::find(&**tx, &row.id).await?.tag.is_some();
        close(cx, tx, row, self.changed_at).await?;
        let reason = if of_image {
            "Asking for the preview again makes it again.".to_owned()
        } else {
            format!("The next push to the {what} makes it again.")
        };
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

async fn open_with_details(
    tx: &WriteTx,
    service_id: &str,
) -> Result<Vec<(previews::Model, Details)>> {
    let rows = open_ones(tx, service_id).await?;
    let mut details = all_details(&**tx, rows.iter().map(|row| &*row.id)).await?;
    let with = |row: previews::Model| {
        let details = details.remove(&row.id).unwrap_or_default();
        (row, details)
    };
    Ok(rows.into_iter().map(with).collect())
}

/// Whether the messages of this app's Git host never say which labels there are.
async fn no_labels(tx: &WriteTx, service_id: &str) -> Result<bool> {
    let source = SourceSpec::find(&**tx, service_id).await?;
    let Some(id) = source.and_then(|source| source.connection_id) else { return Ok(false) };
    let row = connections::Entity::find_by_id(id).one(&**tx).await?;
    Ok(row.is_some_and(|row| ["bitbucket", "azure_devops"].contains(&&*row.provider)))
}

async fn open_ones(tx: &WriteTx, service_id: &str) -> Result<Vec<previews::Model>> {
    let rows = previews::Entity::find()
        .filter(previews::Column::ServiceId.eq(service_id))
        .filter(previews::Column::ClosedAt.is_null());
    Ok(rows.all(&**tx).await?)
}

/// The open preview of a branch of the repository itself: the one of the branch, or the one of a pull
/// request from it.
async fn of_same_code(
    tx: &WriteTx,
    service_id: &str,
    branch: &str,
    of_branch: bool,
) -> Result<Option<previews::Model>> {
    let mut rows = open_ones(tx, service_id).await?;
    rows.retain(|row| row.branch == branch && (row.pull_request == OF_BRANCH) == of_branch);
    let details = all_details(&**tx, rows.iter().map(|row| &*row.id)).await?;
    Ok(rows.into_iter().find(|row| details.get(&row.id).is_some_and(|one| !one.from_fork)))
}

/// Fails if an app has as many previews as it may have, without its `own`. Those that wait for a
/// first approval are counted by themselves. `most` is the limit for branches.
async fn free_place(
    tx: &WriteTx,
    service_id: &str,
    own: impl Fn(&previews::Model) -> bool,
    waiting: bool,
    most: Option<usize>,
) -> Result<()> {
    let mut rows = open_ones(tx, service_id).await?;
    rows.retain(|row| !own(row));
    let details = all_details(&**tx, rows.iter().map(|row| &*row.id)).await?;
    let waits = |row: &previews::Model| {
        details.get(&row.id).is_some_and(|one| one.from_fork && one.approved.is_none())
    };
    let of_branches = rows.iter().filter(|row| row.pull_request == OF_BRANCH).count();
    if let Some(most) = most.filter(|most| of_branches >= *most) {
        let message = format!("Already open previews of branches: {most}. Close one first.");
        return Err(Error::conflict(message));
    }
    if rows.iter().filter(|row| waits(row) == waiting).count() < MOST_OPEN {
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
    stop_deploys(tx, std::slice::from_ref(copy), "The preview was closed.").await?;
    jobs::Entity::update_many()
        .col_expr(jobs::Column::State, Expr::value(JobState::Canceled))
        .filter(jobs::Column::GroupKey.is_in([switch_group(copy), data::group(copy)]))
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
    details.asked = false;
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
    let (project, name) = (&copy.place.project.id, &copy.service.name);
    let name = free_name(tx, project, name, row.pull_request, &row.branch, &environment.id).await?;
    let mut environment = environment.into_active_model();
    environment.deleted_at = Set(None);
    environment.name = Set(name);
    environment.update(&**tx).await?;
    let mut row = row.clone().into_active_model();
    row.closed_at = Set(None);
    row.update(&**tx).await?;
    Ok(())
}

/// Fails for what cannot have previews. A Compose project that was pasted in has no pull requests.
pub(super) async fn can_have(tx: &WriteTx, service: &services::Model) -> Result<()> {
    match service.kind {
        ServiceKind::App => Ok(()),
        ServiceKind::Compose => {
            let source = SourceSpec::find(&**tx, &service.id).await?;
            if source.is_some_and(|source| source.kind != SourceKind::Inline) {
                return Ok(());
            }
            Err(Error::conflict("Only Compose projects from a Git repository can have previews."))
        }
        _ => Err(Error::conflict("Only apps and Compose projects can have previews.")),
    }
}

/// A preview has few visitors, and strangers can open many of them. It shows a branch, so it never
/// uses a pasted Dockerfile, which is sealed for its app alone.
fn for_preview(settings: &Json) -> Json {
    let mut settings = settings.clone();
    if let Some(all) = settings.0.as_object_mut() {
        all.remove("dockerfile");
    }
    if settings.0.get("copies").is_some() {
        settings.0["copies"] = json!(1);
    }
    if let Some(settings) = settings.0.as_object_mut() {
        settings.remove("most_copies");
        // It gets the new commits of its branch, whatever its app does.
        settings.remove("deploy_by_hand");
    }
    settings
}

/// The settings of a preview. `copy` is what there is of it already.
fn settings_of(
    original: &services::Model,
    copy: Option<&services::Model>,
    from_fork: bool,
) -> Result<Json> {
    if original.kind != ServiceKind::Compose {
        return Ok(for_preview(&original.settings));
    }
    let mut settings = StackSettings::read(&original.settings.0)?.for_copy();
    settings.sealed = None;
    if from_fork {
        // A stranger's file could name any private image that these can read.
        settings.registries = Vec::new();
        settings.base_images = Vec::new();
    }
    if let Some(copy) = copy {
        let now = StackSettings::read(&copy.settings.0)?;
        if copy.live_deploy_id.is_some() {
            settings.count_at_least(&now);
        }
        settings.stopped = now.stopped;
        settings.restarted_at = now.restarted_at;
        settings.parts_restarted_at = now.parts_restarted_at;
    }
    Ok(Json(settings.to_json()))
}

/// Gives the copy what its original has now: source, settings, login gate, site rules, config
/// files and env vars. Says whether it may use more than before.
async fn follow(
    cx: &Cx,
    tx: &WriteTx,
    original: &Found,
    details: &Details,
    branch: &str,
) -> Result<bool> {
    let from = &original.service;
    let copy = Found::find_active(&**tx, &details.copy_id).await?;
    let settings = settings_of(from, Some(&copy.service), details.from_fork)?;
    let grows = limits::grows(&copy.service.settings.0, &settings.0);
    let mut service = copy.service.clone().into_active_model();
    service.settings = Set(settings);
    service.update(&**tx).await?;

    // Never off by itself: a person may have switched it on only for the preview.
    if gate::is_own_on(&**tx, &from.id).await? {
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
    if let Some(tag) = &details.tag {
        // Only the tag changes, so no preview runs an image that the app does not have.
        let own = SourceSpec::find(&**tx, &from.id).await?;
        let own = own.ok_or_else(|| Error::conflict("The app has no source any more."))?;
        source.repo = Set(with_tag(&own, tag)?.repo);
        source.branch = Set(None);
    }
    sources::Entity::insert(source).exec_without_returning(&**tx).await?;
    repo_ids::copy(tx, &from.id, &copy.service.id).await?;
    // The code of a fork is somebody else's repository.
    if !details.from_fork {
        deploy_keys::copy(cx, tx, &from.id, &copy.service.id).await?;
    }

    files::follow(cx, tx, original, details).await?;
    copy_vars(cx, tx, original, details).await?;
    Ok(grows)
}

/// They belong to the environment, so what a person sets on the copy itself wins and stays.
pub(super) async fn copy_vars(
    cx: &Cx,
    tx: &WriteTx,
    original: &Found,
    details: &Details,
) -> Result<()> {
    let copy = Found::find_active(&**tx, &details.copy_id).await?;
    let environment_id = &copy.place.environment.id;
    vars::Entity::delete_many()
        .filter(vars::Column::ScopeType.eq(ScopeType::Environment))
        .filter(vars::Column::ScopeId.eq(environment_id))
        .exec(&**tx)
        .await?;
    // Without a database of its own, they would lead to the real one.
    let copied = data::copied(&**tx, &details.copy_id).await?;
    let has_data = copied.is_some();
    if details.from_fork || copied.is_some_and(|copied| copied.database_id.is_none()) {
        return Ok(());
    }
    let mut all = vars_of(tx, ScopeType::Environment, &original.place.environment.id).await?;
    let own = vars_of(tx, ScopeType::Service, &original.service.id).await?;
    all.retain(|var| own.iter().all(|own| own.name != var.name));
    all.extend(own);
    // Nobody can see here where such a value leads, and it is read again at each deploy.
    all.retain(|var| !has_data || env_vars::FromStore::of(var).is_none());
    let swap = Swap::find(cx, &**tx, &details.copy_id).await?;
    // The original's databases stay in its environment, where a preview cannot reach them. Only the
    // one that the preview has a copy of has another place to lead to.
    let mut hidden = Vec::new();
    for (scope, id) in [
        (ScopeType::Project, &original.place.project.id),
        (ScopeType::Team, &original.place.project.team_id),
    ] {
        hidden.extend(vars_of(tx, scope, id).await?.into_iter().map(|var| var.name));
    }
    all.retain_mut(|var| {
        let Some(id) = &var.database_id else { return true };
        var.database_id = swap.as_ref().and_then(|swap| swap.own_instead_of(id));
        if var.database_id.is_none() {
            var.database_part = None;
        }
        // Without this one, the preview would see one of the project or team that the app never
        // sees. So it stays, with no value.
        var.database_id.is_some() || hidden.contains(&var.name)
    });
    if let Some(swap) = &swap {
        let mut above = swap.lead_there_from_above(cx, tx, original).await?;
        above.retain(|var| all.iter().all(|own| own.name != var.name));
        all.extend(above);
    }
    // What the app has only for its previews goes before what it has itself.
    for var in preview_vars(cx, &**tx, &original.service.id).await? {
        all.retain(|own| own.name != var.name);
        let id = new_id("var");
        let sealed = cx.secrets.seal(var.value.expose().as_bytes(), &env_vars::place(&id))?;
        all.push(vars::Model {
            id,
            scope_type: ScopeType::Environment,
            scope_id: environment_id.clone(),
            name: var.name,
            value_sealed: sealed.into(),
            secret: var.secret,
            build_time: var.build_time,
            connection_id: None,
            store_path: None,
            database_id: None,
            database_part: None,
        });
    }
    for var in all {
        let id = new_id("var");
        let value = env_vars::open(cx, &var)?;
        let mut value = value.as_ref().map_or("", Secret::expose).to_owned();
        if let Some(swap) = &swap {
            value = swap.apply(&var.name, &value);
        }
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
            database_id: Set(var.database_id),
            database_part: Set(var.database_part),
        };
        vars::Entity::insert(row).exec_without_returning(&**tx).await?;
    }
    Ok(())
}

pub(super) async fn vars_of(tx: &WriteTx, scope: ScopeType, id: &str) -> Result<Vec<vars::Model>> {
    let rows = vars::Entity::find()
        .filter(vars::Column::ScopeType.eq(scope))
        .filter(vars::Column::ScopeId.eq(id));
    Ok(rows.all(&**tx).await?)
}

pub(super) async fn deploy(cx: &Cx, tx: &WriteTx, copy_id: &str) -> Result<()> {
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

/// Such as `Shop PR 12`, or `Shop fix/login` for a branch.
async fn free_name(
    tx: &WriteTx,
    project_id: &str,
    service: &str,
    number: i64,
    branch: &str,
    own_id: &str,
) -> Result<String> {
    let others = environments::Entity::find()
        .filter(environments::Column::ProjectId.eq(project_id))
        .filter(environments::Column::DeletedAt.is_null())
        .filter(environments::Column::Id.ne(own_id))
        .all(&**tx)
        .await?;
    let start: String = service.chars().take(100).collect();
    let first = if number == OF_BRANCH {
        let branch: String = short(branch).chars().take(80).collect();
        clean_name(&format!("{start} {branch}"))?
    } else {
        clean_name(&format!("{start} PR {number}"))?
    };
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
pub(super) fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}
