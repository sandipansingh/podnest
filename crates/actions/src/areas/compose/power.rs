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
        if is_stopped(&stack(tx, &self.id).await?.service)? {
            return Err(Error::conflict("It is stopped. Start it instead."));
        }
        let warnings = vec!["It does not answer for a moment.".to_owned()];
        Ok(Change { warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = stack(tx, &self.id).await?.service;
        set(cx, tx, service, json!({ "restarted_at": cx.clock.now_ms() })).await?;
        let reason = "A restart cannot be undone.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}
