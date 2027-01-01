//! What a team was already told, so that it hears about each trouble once.

use podnest_actions::areas::{environments::Place, notifications, services::Found};
use podnest_core::{Clock, Error, Result, new_id};
use podnest_db::{
    Db, WriteTx,
    entities::{alerts, servers, teams},
    kinds::{AlertState, ServiceKind},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use podnest_integrations::notifications::{Fact, Level, Notice};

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
        open(watch.db, watch.clock, watch.dashboard(), team_id, self.rule, subject, &notice).await
    }

    /// Closes the alert if there is one, and tells the team that it is over.
    pub async fn close(&self, watch: &Watch<'_>, subject: &Subject, notice: Notice) -> Result<()> {
        for alert in self.open.iter().filter(|alert| subject.is(alert)) {
            close(watch.db, watch.clock, watch.dashboard(), alert, Some(&notice)).await?;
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
            close(watch.db, watch.clock, watch.dashboard(), alert, None).await?;
        }
        Ok(())
    }
}

/// Saves an alert and tells the team. The caller knows that there is none yet.
pub async fn open(
    db: &Db,
    clock: &dyn Clock,
    dashboard: Option<&str>,
    team_id: &str,
    rule: &str,
    subject: Subject,
    notice: &Notice,
) -> Result<()> {
    let (service_id, server_id) = match subject {
        Subject::Service(id) => (Some(id), None),
        Subject::Server(id) => (None, Some(id)),
    };
    let about = [service_id.clone(), server_id.clone()];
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
    let [service_id, server_id] = about.each_ref().map(Option::as_deref);
    tell(&tx, clock, dashboard, team_id, (service_id, server_id), notice).await?;
    tx.commit().await
}

/// Without a notice, the team is not told. Another look may have closed it since it was read. Then
/// the team knows already.
pub async fn close(
    db: &Db,
    clock: &dyn Clock,
    dashboard: Option<&str>,
    alert: &alerts::Model,
    notice: Option<&Notice>,
) -> Result<()> {
    let tx = db.begin_write().await?;
    let closed = alerts::Entity::update_many()
        .set(alerts::ActiveModel {
            state: Set(AlertState::Closed),
            closed_at: Set(Some(clock.now_ms())),
            ..Default::default()
        })
        .filter(alerts::Column::Id.eq(&alert.id))
        .filter(alerts::Column::State.eq(AlertState::Open))
        .exec(&*tx)
        .await?;
    if closed.rows_affected == 0 {
        return Ok(());
    }
    if let Some(notice) = notice {
        let about = (alert.service_id.as_deref(), alert.server_id.as_deref());
        tell(&tx, clock, dashboard, &alert.team_id, about, notice).await?;
    }
    tx.commit().await
}

/// Sends the message with where the service is and a link to its page, or to that of the server.
/// Names are not unique, so without this nobody knows which one is meant. `about` is the ID of the
/// service or of the server.
pub async fn tell(
    tx: &WriteTx,
    clock: &dyn Clock,
    dashboard: Option<&str>,
    team_id: &str,
    about: (Option<&str>, Option<&str>),
    notice: &Notice,
) -> Result<()> {
    let mut notice = notice.clone();
    let page = match about {
        (Some(id), _) => {
            match Found::find(&**tx, id).await {
                Ok(found) if found.place.project.team_id == team_id => {
                    let Place { project, environment, .. } = &found.place;
                    let names = [("Project", &project.name), ("Environment", &environment.name)];
                    let facts = names
                        .map(|(name, value)| Fact { name: name.to_owned(), value: value.clone() });
                    notice.facts.splice(0..0, facts);
                    Some(page_of(&found, &notice.event))
                }
                // It is gone for good or belongs to another team now. The message still goes out.
                Ok(_) | Err(Error::NotFound { .. }) => None,
                Err(error) => return Err(error),
            }
        }
        (None, Some(id)) => Some(format!("servers/{id}")),
        // Podnest's own backup.
        (None, None) if notice.event.starts_with("backup.") => Some("backups".to_owned()),
        (None, None) => None,
    };
    notice.url = dashboard.zip(page).map(|(domain, page)| format!("https://{domain}/{page}"));
    notifications::send_about(tx, clock, team_id, about.0, &notice).await
}

fn page_of(Found { service, place }: &Found, event: &str) -> String {
    let id = &service.id;
    let tabs = [
        ("app.memory_", "/usage"),
        ("app.cpu_", "/usage"),
        ("backup.", "/backups"),
        ("domain.", "/domains"),
    ];
    let tab = tabs.iter().find(|(start, _)| event.starts_with(start)).map_or("", |(_, tab)| *tab);
    match service.kind {
        ServiceKind::App => format!("projects/{}/apps/{id}{tab}", place.project.id),
        ServiceKind::Database => format!("databases/{id}{tab}"),
        ServiceKind::Compose => format!("compose/{id}"),
        ServiceKind::Template => format!("templates/installed/{id}"),
    }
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

#[cfg(test)]
mod tests {
    use podnest_actions::testing::Team;
    use podnest_db::{
        entities::{jobs, notification_targets},
        sea_orm::ActiveModelTrait,
        testing::both,
        values::Json,
    };
    use serde_json::json;

    use super::*;

    /// Two looks can run side by side, and both found the alert open.
    #[tokio::test]
    async fn the_end_of_an_alert_is_told_once() {
        both(async |db| {
            let (cx, team) = Team::new(db).await;
            let tx = cx.db.begin_write().await.unwrap();
            notification_targets::ActiveModel {
                id: Set(new_id("ntt")),
                team_id: Set(team.id.clone()),
                provider: Set("webhook".into()),
                name: Set("Hook".into()),
                settings_sealed: Set(String::new().into()),
                events: Set(Json(json!(["*"]))),
            }
            .insert(&*tx)
            .await
            .unwrap();
            let alert = alerts::ActiveModel {
                id: Set(new_id("alr")),
                team_id: Set(team.id.clone()),
                service_id: Set(None),
                server_id: Set(None),
                rule: Set("site.down".into()),
                state: Set(AlertState::Open),
                opened_at: Set(1),
                closed_at: Set(None),
            };
            let alert = alert.insert(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            let notice = Notice {
                event: "site.up".into(),
                level: Level::Success,
                title: "shop answers again".into(),
                text: String::new(),
                facts: Vec::new(),
                url: None,
                at_ms: 2,
            };
            for _ in 0..2 {
                close(&cx.db, &*cx.clock, None, &alert, Some(&notice)).await.unwrap();
            }
            let row = alerts::Entity::find_by_id(&alert.id).one(cx.db.read()).await.unwrap();
            assert_eq!(row.unwrap().state, AlertState::Closed);
            assert_eq!(jobs::Entity::find().all(cx.db.read()).await.unwrap().len(), 1);
        })
        .await;
    }
}
