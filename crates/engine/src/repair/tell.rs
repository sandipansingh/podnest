//! Tells a team what repair found.

use podnest_core::{Result, new_id};
use podnest_db::{
    entities::{alerts, environments, projects, services},
    kinds::AlertState,
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter},
};
use podnest_integrations::notifications::{Level, Notice};

use crate::{
    Engine,
    monitoring::trouble::{self, tell},
};

pub fn notice(engine: &Engine, event: &str, level: Level, title: String, text: String) -> Notice {
    let at_ms = engine.cx.clock.now_ms();
    Notice { event: event.to_owned(), level, title, text, facts: Vec::new(), url: None, at_ms }
}

/// Opens an alert about a service and tells its team, unless the team knows already.
pub async fn open(
    engine: &Engine,
    service: &services::Model,
    rule: &str,
    notice: &Notice,
) -> Result<()> {
    let cx = &engine.cx;
    let tx = cx.db.begin_write().await?;
    let environment = environments::Entity::find_by_id(&service.environment_id).one(&*tx).await?;
    let Some(environment) = environment else { return Ok(()) };
    let project = projects::Entity::find_by_id(&environment.project_id).one(&*tx).await?;
    let Some(project) = project else { return Ok(()) };
    let known = alerts::Entity::find()
        .filter(alerts::Column::Rule.eq(rule))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::ServiceId.eq(&service.id))
        .one(&*tx)
        .await?;
    if known.is_some() {
        return Ok(());
    }
    alerts::Entity::insert(alerts::ActiveModel {
        id: Set(new_id("alr")),
        team_id: Set(project.team_id.clone()),
        service_id: Set(Some(service.id.clone())),
        server_id: Set(None),
        rule: Set(rule.to_owned()),
        state: Set(AlertState::Open),
        opened_at: Set(cx.clock.now_ms()),
        closed_at: Set(None),
    })
    .exec_without_returning(&*tx)
    .await?;
    let dashboard = engine.config.dashboard_domain.as_deref();
    let about = (Some(&*service.id), None);
    tell(&tx, &*cx.clock, dashboard, &project.team_id, about, notice).await?;
    tx.commit().await
}

/// Closes an alert. The team is told if there is something to say.
pub async fn close(engine: &Engine, alert: alerts::Model, notice: Option<&Notice>) -> Result<()> {
    let (cx, dashboard) = (&engine.cx, engine.config.dashboard_domain.as_deref());
    trouble::close(&cx.db, &*cx.clock, dashboard, &alert, notice).await
}
