//! Stop, start, restart, delete and restore.

use super::*;

const LOST: &str = "Apps that use this database stop working until it is back.";
const STILL_OPEN: &str = "An app that had its folder keeps using the file until the app's next \
                          deploy or restart. What it writes there is lost, so restart it first.";

#[derive(Serialize, Deserialize)]
pub struct StopDatabase {
    pub id: String,
}

#[derive(Serialize, Deserialize)]
pub struct StartDatabase {
    pub id: String,
}

/// Stopping and starting are the same change in two directions.
macro_rules! switch {
    ($action:ident, $name:literal, $risk:expr, $stopped:literal, $opposite:ident, $already:literal,
     $warnings:expr) => {
        register_action!($action);

        #[async_trait]
        impl Action for $action {
            const NAME: &'static str = $name;
            const PERMISSION: &'static str = "databases.update";
            const RISK: Risk = $risk;
            const AI_MAY_BE_ALLOWED: bool = matches!($risk, Risk::Risky);
            type Output = Ref;

            async fn target(&self, tx: &WriteTx) -> Result<Target> {
                Ok(find_active(&**tx, &self.id).await?.target())
            }

            async fn preview(&self, tx: &WriteTx) -> Result<Change> {
                let Found { service, database, .. } = find_active(&**tx, &self.id).await?;
                if $stopped {
                    folder::must_be_a_server(&database, "stopped. Stop its apps instead")?;
                }
                if Settings::read(&service)?.stopped == $stopped {
                    return Err(Error::conflict($already));
                }
                Ok(Change {
                    before: json!({ "stopped": !$stopped }),
                    after: json!({ "stopped": $stopped }),
                    warnings: $warnings,
                })
            }

            async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
                let service = find_active(&**tx, &self.id).await?.service;
                let settings = Settings { stopped: $stopped, ..Settings::read(&service)? };
                let service = settings.save(tx, service).await?;
                apply_later(cx, tx, &service).await?;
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
    StopDatabase,
    "databases.stop",
    Risk::Risky,
    true,
    StartDatabase,
    "This database is already stopped.",
    vec![LOST.to_owned()]
);
switch!(
    StartDatabase,
    "databases.start",
    Risk::Safe,
    false,
    StopDatabase,
    "This database is not stopped.",
    Vec::new()
);

#[derive(Serialize, Deserialize)]
pub struct RestartDatabase {
    pub id: String,
}

register_action!(RestartDatabase);

#[async_trait]
impl Action for RestartDatabase {
    const NAME: &'static str = "databases.restart";
    // The same as for every other service.
    const PERMISSION: &'static str = "services.restart";
    const RISK: Risk = Risk::Risky;
    const AI_MAY_BE_ALLOWED: bool = true;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        if Settings::read(&find_active(&**tx, &self.id).await?.service)?.stopped {
            return Err(Error::conflict("This database is stopped. Start it instead."));
        }
        let warnings = vec!["Apps lose the database for a moment.".to_owned()];
        Ok(Change { warnings, ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = find_active(&**tx, &self.id).await?.service;
        let restarted_at = Some(cx.clock.now_ms());
        let settings = Settings { restarted_at, ..Settings::read(&service)? };
        let service = settings.save(tx, service).await?;
        apply_later(cx, tx, &service).await?;
        let reason = "A restart cannot be undone.".to_owned();
        Ok((Ref { id: self.id.clone() }, Undo::Impossible { reason }))
    }
}

/// Moves a database and its data to the bin, where they stay for 7 days.
#[derive(Serialize, Deserialize)]
pub struct DeleteDatabase {
    pub id: String,
}

register_action!(DeleteDatabase);

#[async_trait]
impl Action for DeleteDatabase {
    const NAME: &'static str = "databases.delete";
    const PERMISSION: &'static str = "databases.delete";
    const RISK: Risk = Risk::Risky;
    const AI_MAY_BE_ALLOWED: bool = true;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find_active(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find_active(&**tx, &self.id).await?;
        folder::check_unused(tx, &found).await?;
        let before = found.describe();
        let mut after = before.clone();
        after["in_bin"] = json!(true);
        let file = input::engine(&found.database.engine)?.is_file();
        let warning = if file { STILL_OPEN } else { LOST };
        let mut warnings = vec![warning.to_owned()];
        let start = "These are connected to it, and cannot be deployed without it:";
        warnings.extend(apps::warning(tx, &self.id, start).await?);
        Ok(Change { before, after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = find_active(&**tx, &self.id).await?.service;
        let expects = move_to(cx, tx, service, Some(cx.clock.now_ms())).await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: RestoreDatabase::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Takes a database out of the bin, with its data.
#[derive(Serialize, Deserialize)]
pub struct RestoreDatabase {
    pub id: String,
}

register_action!(RestoreDatabase);

#[async_trait]
impl Action for RestoreDatabase {
    const NAME: &'static str = "databases.restore";
    const PERMISSION: &'static str = "databases.delete";
    // Its image decides what code runs.
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(&**tx, &self.id).await?.target())
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find(&**tx, &self.id).await?;
        if found.service.deleted_at.is_none() {
            return Err(Error::conflict("This database is not in the bin."));
        }
        if found.environment.deleted_at.is_some() || found.project.deleted_at.is_some() {
            return Err(Error::conflict("Its project is in the bin. Restore that first."));
        }
        let before = found.describe();
        let mut after = before.clone();
        after["in_bin"] = json!(false);
        let warnings = found
            .database
            .public_port
            .map(|port| format!("It was open to the internet, and will be again, on port {port}."));
        Ok(Change { before, after, warnings: warnings.into_iter().collect() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let service = find(&**tx, &self.id).await?.service;
        let environment_id = service.environment_id.clone();
        let expects = move_to(cx, tx, service, None).await?;
        limits::hold(tx, &environment_id, Some(&self.id)).await?;
        let args = json!({ "id": self.id });
        let undo = Undo::Run { action: DeleteDatabase::NAME, args, expects };
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// Moves it in or out of the bin, and describes it afterwards. A volume that was deleted before
/// the database has another time, so it stays in the bin.
async fn move_to(
    cx: &Cx,
    tx: &WriteTx,
    service: services::Model,
    to: Option<i64>,
) -> Result<Value> {
    let all = volumes::Entity::find().filter(volumes::Column::ServiceId.eq(&service.id));
    for volume in all.all(&**tx).await? {
        if volume.deleted_at == service.deleted_at {
            let mut volume = volume.into_active_model();
            volume.deleted_at = Set(to);
            volume.update(&**tx).await?;
        }
    }
    let mut row = service.into_active_model();
    row.deleted_at = Set(to);
    let service = row.update(&**tx).await?;
    apply_later(cx, tx, &service).await?;
    Ok(find(&**tx, &service.id).await?.describe())
}
