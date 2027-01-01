//! Tells the team how a deploy went, once for each. A deploy that a person stopped is no news.

use podnest_actions::areas::{
    deploys::is_stopped, environments::Place, notifications, services::Found,
};
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::deploys,
    kinds::{DeployState, ServiceKind},
};
use podnest_integrations::notifications::{Fact, Level, Notice};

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
    say(engine, tx, row, &found.place, what).await
}

/// A message about one deploy. It leaves the server, so nothing that an app printed belongs in it.
pub(super) async fn say(
    engine: &Engine,
    tx: &WriteTx,
    row: &deploys::Model,
    place: &Place,
    (event, level, title, text): (&str, Level, String, String),
) -> Result<()> {
    let fact = |name: &str, value: String| Fact { name: name.to_owned(), value };
    let mut facts = vec![
        fact("Project", place.project.name.clone()),
        fact("Environment", place.environment.name.clone()),
        fact("Deploy", format!("#{}", row.number)),
    ];
    facts.extend(row.branch.clone().map(|branch| fact("Branch", branch)));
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
