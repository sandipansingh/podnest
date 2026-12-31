//! Deploys that wait for a time, see `deploy_times` in `actions`.

use podnest_actions::areas::deploy_times::{RUN_PLAN, START, run_plan, start};
use podnest_core::{Error, Result};
use podnest_db::queue::{Job, JobKind};

use crate::{deploy, work::Handler};

inventory::submit! {
    Handler {
        kind: JobKind::Deploy,
        name: START,
        run: |engine, job, stop| Box::pin(async move {
            let id = text(&job, "deploy_id")?;
            if start(&engine.cx, id, job.payload["at_any_time"] == true).await? {
                deploy::deploy(&engine, id, stop).await?;
            }
            Ok(())
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: RUN_PLAN,
        run: |engine, job, _| Box::pin(async move {
            run_plan(&engine.cx, text(&job, "service_id")?, text(&job, "plan_id")?).await
        }),
    }
}

fn text<'a>(job: &'a Job, name: &str) -> Result<&'a str> {
    job.payload[name].as_str().ok_or_else(|| Error::not_found("deploy"))
}
