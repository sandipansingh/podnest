//! Tells the team how a deploy went, once for each. A deploy that a person stopped is no news.

use podnest_actions::areas::{
    compose::StackSettings,
    deploys::is_stopped,
    environments::Place,
    notifications,
    services::{Found, Reach, SourceSpec},
};
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::{deploys, previews},
    kinds::{DeployState, ServiceKind, SourceKind},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::notifications::{Fact, Level, Notice};

use super::facts;
use crate::Engine;

/// Call this in the transaction that saves the failure. `row` is the deploy as it was before, so its
/// state says how far it came.
///
/// The reason is left out: it can hold what the app or its build printed, and messages leave the
/// server.
pub(crate) async fn failed(engine: &Engine, tx: &WriteTx, row: &deploys::Model) -> Result<()> {
    if matches!(row.state, DeployState::Failed | DeployState::Canceled) {
        return Ok(());
    }
    let Found { service, place } = match Found::find_active(&**tx, &row.service_id).await {
        Err(Error::NotFound { .. }) => return Ok(()),
        found => found?,
    };
    let mut text = match row.state {
        DeployState::Starting => "The new version could not be started.",
        DeployState::Checking => "The new version started, but did not answer as it should.",
        // An update of a one-click service is looked at again after a while.
        DeployState::Ready => "The new version answered at first, but then stopped working.",
        _ => "It failed before the new version could start.",
    }
    .to_owned();
    // Projects of several containers change in place, so for them this is not sure.
    if service.kind == ServiceKind::App
        && service.live_deploy_id.is_some()
        && !is_stopped(&**tx, &service.id).await?
    {
        text.push_str(" The version from before is still live.");
    }
    text.push_str(" The page of the deploy says why.");
    let title = format!("{} did not deploy", service.name);
    say(engine, tx, row, &place, ("deploy.failed", Level::Error, title, text)).await
}

/// Call this in the transaction that makes a new version live.
pub(super) async fn worked(
    engine: &Engine,
    tx: &WriteTx,
    row: &deploys::Model,
    found: &Found,
) -> Result<()> {
    let title = format!("{} was deployed", found.service.name);
    let text = "The new version is live.".to_owned();
    let what = (notifications::DEPLOY_LIVE, Level::Success, title, text);
    let address = address(engine, tx, row, found).await?;
    let more = address.map(|host| fact("Address", format!("https://{host}")));
    send(engine, tx, row, &found.place, what, more).await
}

/// Where visitors see this version. None if they cannot.
async fn address(
    engine: &Engine,
    tx: &WriteTx,
    row: &deploys::Model,
    found: &Found,
) -> Result<Option<String>> {
    let has_page = match found.service.kind {
        ServiceKind::App => Reach::lets_visitors_in(&found.service, row),
        ServiceKind::Compose => !StackSettings::read(&row.settings.0)?.web.is_empty(),
        _ => false,
    };
    if !has_page {
        return Ok(None);
    }
    facts::address(engine, &**tx, found).await
}

/// A message about one deploy. It leaves the server, so nothing that an app printed belongs in it.
pub(super) async fn say(
    engine: &Engine,
    tx: &WriteTx,
    row: &deploys::Model,
    place: &Place,
    what: (&str, Level, String, String),
) -> Result<()> {
    send(engine, tx, row, place, what, None).await
}

fn fact(name: &str, value: String) -> Fact {
    Fact { name: name.to_owned(), value }
}

/// `more` is one more detail, after those that every message about a deploy has.
async fn send(
    engine: &Engine,
    tx: &WriteTx,
    row: &deploys::Model,
    place: &Place,
    (event, level, title, text): (&str, Level, String, String),
    more: Option<Fact>,
) -> Result<()> {
    let mut facts = vec![
        fact("Project", place.project.name.clone()),
        fact("Environment", place.environment.name.clone()),
        fact("Deploy", format!("#{}", row.number)),
    ];
    facts.extend(row.branch.clone().map(|branch| fact("Branch", branch)));
    match &row.commit_sha {
        Some(commit) => {
            facts.push(fact("Commit", commit.get(..7).unwrap_or(commit).to_owned()));
        }
        None => {
            let source = SourceSpec::find(&**tx, &row.service_id).await?;
            let image = source.filter(|source| source.kind == SourceKind::Image);
            facts.extend(image.and_then(|source| source.repo).map(|name| fact("Image", name)));
        }
    }
    // The preview of a pull request has an environment of its own. A branch has no number.
    let pull = previews::Entity::find()
        .filter(previews::Column::EnvironmentId.eq(&place.environment.id))
        .filter(previews::Column::PullRequest.gt(0))
        .one(&**tx)
        .await?;
    facts.extend(pull.map(|row| fact("Pull request", format!("#{}", row.pull_request))));
    facts.extend(more);
    let cx = &engine.cx;
    let dashboard = engine.config.dashboard_domain.as_ref();
    let notice = Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts,
        url: dashboard.map(|domain| format!("https://{domain}/deploys/{}", row.id)),
        at_ms: cx.clock.now_ms(),
    };
    let team_id = &place.project.team_id;
    notifications::send_about(tx, &*cx.clock, team_id, Some(&row.service_id), &notice).await
}
