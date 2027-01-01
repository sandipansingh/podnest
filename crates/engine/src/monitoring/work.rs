//! Connects monitoring to engine's loop.

use std::sync::LazyLock;

use podnest_actions::LOCAL_SERVER;
use podnest_db::queue::JobKind;
use tokio::sync::Mutex;

use super::{Meter, Watch, check, notify, space};
use crate::{
    Engine, repair,
    routes::Tls,
    work::{Every, Handler},
};

/// There is one engine in a program. It holds nothing while monitoring is off.
static METER: LazyLock<Mutex<Meter>> = LazyLock::new(Mutex::default);

inventory::submit! {
    Every {
        name: "monitoring",
        seconds: 60,
        run: |engine| Box::pin(async move {
            // Right after a restart sites are still starting. That has a message of its own.
            if !repair::may_build(&engine, LOCAL_SERVER).await? {
                return Ok(());
            }
            check(&watch(&engine)).await
        }),
    }
}

inventory::submit! {
    // Apart from the checks, so that sites that answer slowly do not hold it up.
    Every {
        name: "usage",
        seconds: 60,
        run: |engine| Box::pin(async move { METER.lock().await.measure(&watch(&engine)).await }),
    }
}

inventory::submit! {
    // Counting files can take minutes.
    Every {
        name: "disk space",
        seconds: 60,
        run: |engine| Box::pin(async move {
            // Right after a restart the servers have enough to do.
            if !repair::may_build(&engine, LOCAL_SERVER).await? {
                return Ok(());
            }
            space::check(&watch(&engine), &engine.cx).await
        }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: notify::HANDLER,
        run: |engine, job, _| Box::pin(async move {
            let cx = &engine.cx;
            notify::deliver(&cx.db, &cx.secrets, &*cx.clock, &job).await
        }),
    }
}

fn watch(engine: &Engine) -> Watch<'_> {
    let config = &engine.config;
    Watch {
        db: &engine.cx.db,
        clock: &*engine.cx.clock,
        hosts: &engine.servers,
        tls: if config.tls_internal { Tls::Internal } else { Tls::Public { email: None } },
        apps_domain: config.apps_domain.clone(),
        dashboard_domain: config.dashboard_domain.clone(),
    }
}
