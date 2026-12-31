//! What a team was already told, so that it hears about each trouble once.

use podnest_actions::areas::notifications;
use podnest_core::{Clock, Result, new_id};
use podnest_db::{
    Db,
    entities::{alerts, servers, teams},
    kinds::AlertState,
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    },
};
use podnest_integrations::notifications::{Level, Notice};

use super::Watch;

pub enum Subject {
    Service(String),
    Server(String),
}

impl Subject {
    pub fn is(&self, alert: &alerts::Model) -> bool {
        match self {
            Self::Service(id) => alert.service_id.as_ref() == Some(id),
            Self::Server(id) => alert.server_id.as_ref() == Some(id),
        }
    }
}

/// The open alerts of one rule.
pub struct Known {
    rule: &'static str,
    open: Vec<alerts::Model>,
}

impl Known {
    pub async fn load(watch: &Watch<'_>, rule: &'static str) -> Result<Self> {
        let open = alerts::Entity::find()
            .filter(alerts::Column::Rule.eq(rule))
            .filter(alerts::Column::State.eq(AlertState::Open))
            .all(watch.db.read())
            .await?;
        Ok(Self { rule, open })
    }

    pub fn has(&self, subject: &Subject) -> bool {
        self.open.iter().any(|alert| subject.is(alert))
    }

    /// The services that have one.
    pub fn services(&self) -> impl Iterator<Item = &str> {
        self.open.iter().filter_map(|alert| alert.service_id.as_deref())
    }

    /// Opens an alert and tells the team, unless it knows already.
    pub async fn open(
        &self,
        watch: &Watch<'_>,
        team_id: &str,
        subject: Subject,
        notice: Notice,
    ) -> Result<()> {
        if self.has(&subject) {
            return Ok(());
        }
        open(watch.db, watch.clock, team_id, self.rule, subject, &notice).await
    }

    /// Closes the alert if there is one, and tells the team that it is over.
    pub async fn close(&self, watch: &Watch<'_>, subject: &Subject, notice: Notice) -> Result<()> {
        for alert in self.open.iter().filter(|alert| subject.is(alert)) {
            close(watch.db, watch.clock, alert, Some(&notice)).await?;
        }
        Ok(())
    }

    /// Closes alerts about things that nobody looks at any more. The team is not told.
    pub async fn forget(
        &self,
        watch: &Watch<'_>,
        over: impl Fn(&alerts::Model) -> bool,
    ) -> Result<()> {
        for alert in self.open.iter().filter(|alert| over(alert)) {
            close(watch.db, watch.clock, alert, None).await?;
        }
        Ok(())
    }
}

/// Saves an alert and tells the team. The caller knows that there is none yet.
pub async fn open(
    db: &Db,
    clock: &dyn Clock,
    team_id: &str,
    rule: &str,
    subject: Subject,
    notice: &Notice,
) -> Result<()> {
    let (service_id, server_id) = match subject {
        Subject::Service(id) => (Some(id), None),
        Subject::Server(id) => (None, Some(id)),
    };
    let about = service_id.clone();
    let tx = db.begin_write().await?;
    alerts::Entity::insert(alerts::ActiveModel {
        id: Set(new_id("alr")),
        team_id: Set(team_id.to_owned()),
        service_id: Set(service_id),
        server_id: Set(server_id),
        rule: Set(rule.to_owned()),
        state: Set(AlertState::Open),
        opened_at: Set(clock.now_ms()),
        closed_at: Set(None),
    })
    .exec_without_returning(&*tx)
    .await?;
    notifications::send_about(&tx, clock, team_id, about.as_deref(), notice).await?;
    tx.commit().await
}

/// Without a notice, the team is not told.
pub async fn close(
    db: &Db,
    clock: &dyn Clock,
    alert: &alerts::Model,
    notice: Option<&Notice>,
) -> Result<()> {
    let tx = db.begin_write().await?;
    let mut row = alert.clone().into_active_model();
    row.state = Set(AlertState::Closed);
    row.closed_at = Set(Some(clock.now_ms()));
    row.update(&*tx).await?;
    if let Some(notice) = notice {
        let about = alert.service_id.as_deref();
        notifications::send_about(&tx, clock, &alert.team_id, about, notice).await?;
    }
    tx.commit().await
}

pub fn notice(watch: &Watch<'_>, event: &str, level: Level, title: String, text: String) -> Notice {
    Notice {
        event: event.to_owned(),
        level,
        title,
        text,
        facts: Vec::new(),
        url: None,
        at_ms: watch.clock.now_ms(),
    }
}

/// Who hears about a server: its team. A server for everybody belongs to the first team, which
/// looks after the install. `None` before the setup.
pub async fn team_of(watch: &Watch<'_>, server: &servers::Model) -> Result<Option<String>> {
    if server.team_id.is_some() {
        return Ok(server.team_id.clone());
    }
    let first = teams::Entity::find().order_by_asc(teams::Column::Id).one(watch.db.read()).await?;
    Ok(first.map(|team| team.id))
}
