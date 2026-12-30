//! Connects monitoring to engine's loop.

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use podnest_core::Result;
use podnest_db::queue::JobKind;
use tokio::sync::Mutex;

use super::{Hosts, Meter, Watch, check, notify};
use crate::{
    Engine,
    host::Host,
    routes::Tls,
    work::{Every, Handler},
};

/// There is one engine in a program. It holds nothing while monitoring is off.
static METER: LazyLock<Mutex<Meter>> = LazyLock::new(Mutex::default);

inventory::submit! {
    Every {
        name: "monitoring",
        seconds: 60,
        run: |engine| Box::pin(async move { check(&watch(&engine)).await }),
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
        hosts: engine,
        tls: if config.tls_internal { Tls::Internal } else { Tls::Public { email: None } },
        apps_domain: config.apps_domain.clone(),
    }
}

#[async_trait]
impl Hosts for Engine {
    async fn host(&self, server_id: &str) -> Result<Arc<dyn Host>> {
        Self::host(self, server_id)
    }
}
