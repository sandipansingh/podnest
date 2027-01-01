//! Stop, start and restart, for Compose projects and one-click services.

use super::*;

#[derive(Serialize, Deserialize)]
pub struct StopCompose {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct StartCompose {
    pub id: String,
}

/// Makes every container again, without a deploy.
#[derive(Serialize, Deserialize)]
pub struct RestartCompose {
    pub id: String,
    /// Only this service of the project, by its name in the Compose file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
}

impl RestartCompose {
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into(), part: None }
    }

    /// Fails if the version that runs has no such service.
    async fn check_part(&self, tx: &WriteTx, service: &services::Model) -> Result<()> {
        let Some(part) = &self.part else { return Ok(()) };
        let live = match &service.live_deploy_id {
            Some(id) => deploys::Entity::find_by_id(id).one(&**tx).await?,
            None => None,
        };
        let live = live.map(|live| StackSettings::read(&live.settings.0)).transpose()?;
        if live.is_some_and(|live| live.images.contains_key(part)) {
            return Ok(());
        }
        Err(Error::not_found("service"))
    }
}

async fn stack(tx: &WriteTx, id: &str) -> Result<Found> {
    let found = Found::find_active(&**tx, id).await?;
    if is_stack(found.service.kind) { Ok(found) } else { Err(Error::not_found("Compose project")) }
}

fn is_stopped(service: &services::Model) -> Result<bool> {
    Ok(StackSettings::read(&service.settings.0)?.stopped)
}

/// Changes only these settings, and tells `engine`.
async fn set(cx: &Cx, tx: &WriteTx, service: services::Model, change: Value) -> Result<()> {
    let mut settings = service.settings.0.clone();
    if !settings.is_object() {
        settings = json!({});
    }
    for (name, value) in change.as_object().into_iter().flatten() {
        settings[name] = value.clone();
    }
    let job = NewJob {
        kind: JobKind::Switch,
        payload: json!({ "handler": APPLY, "service_id": service.id }),
        server_id: service.server_id.clone(),
        group_key: Some(switch_group(&service.id)),
        run_at_ms: cx.clock.now_ms(),
    };
    let mut row = service.into_active_model();
    row.settings = Set(Json(settings));
    row.update(&**tx).await?;
    queue::enqueue(tx, job).await?;
    Ok(())
}

/// Stopping and starting are the same change in two directions.
macro_rules! switch {
    ($action:ident, $name:literal, $risk:expr, $stopped:literal, $opposite:ident, $already:literal,
     $warnings:expr) => {
        register_action!($action);

        #[async_trait]
        impl Action for $action {
            const NAME: &'static str = $name;
            const PERMISSION: &'static str = "services.update";
            const RISK: Risk = $risk;
            type Output = Ref;

            async fn target(&self, tx: &WriteTx) -> Result<Target> {
                Ok(stack(tx, &self.id).await?.target())
            }

            async fn preview(&self, tx: &WriteTx) -> Result<Change> {
                if is_stopped(&stack(tx, &self.id).await?.service)? == $stopped {
                    return Err(Error::conflict($already));
                }
                Ok(Change {
                    before: json!({ "stopped": !$stopped }),
                    after: json!({ "stopped": $stopped }),
                    warnings: $warnings,
                })
            }

            async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
                let service = stack(tx, &self.id).await?.service;
                set(cx, tx, service, json!({ "stopped": $stopped })).await?;
                let undo = Undo::Run {
                    action: $opposite::NAME,
                    args: json!({ "id": self.id }),
                    expects: json!({ "stopped": $stopped }),
                };
                Ok((Ref { id: self.id.clone() }, undo))
            }
        }
    };
}

switch!(
    StopCompose,
    "compose.stop",
    Risk::Risky,
    true,
    StartCompose,
    "It is already stopped.",
    vec!["All its containers stop. Its data stays.".to_owned()]
);
switch!(
    StartCompose,
    "compose.start",
    Risk::Safe,
    false,
    StopCompose,
    "It is not stopped.",
    Vec::new()
);

register_action!(RestartCompose);

#[async_trait]
impl Action for RestartCompose {
    const NAME: &'static str = "compose.restart";
    const PERMISSION: &'static str = "services.restart";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(stack(tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let service = stack(tx, &self.id).await?.service;
        if is_stopped(&service)? {
            return Err(Error::conflict("It is stopped. Start it instead."));
        }
        self.check_part(tx, &service).await?;
        let warnings = vec!["It does not answer for a moment.".to_owned()];
        Ok(Change { warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = stack(tx, &self.id).await?.service;
        let now = cx.clock.now_ms();
        let change = match &self.part {
            Some(part) => {
                let mut parts = StackSettings::read(&service.settings.0)?.parts_restarted_at;
                parts.insert(part.clone(), now);
                json!({ "parts_restarted_at": parts })
            }
            None => json!({ "restarted_at": now }),
        };
        set(cx, tx, service, change).await?;
        let reason = "A restart cannot be undone.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
