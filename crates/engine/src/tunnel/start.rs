//! When engine looks after the tunnel: every minute, right after a person switches it, and as soon
//! as a lost connection is back.

use std::time::Duration;

use podnest_actions::{
    LOCAL_SERVER,
    areas::tunnel::{TunnelState, status},
};
use podnest_core::Result;
use podnest_db::queue::JobKind;
use tokio::time::sleep;

use crate::{
    Engine,
    work::{Every, Handler},
};

inventory::submit! {
    Every {
        name: "tunnel",
        seconds: 60,
        run: |engine| Box::pin(async move { look_after(&engine).await }),
    }
}

inventory::submit! {
    Handler {
        kind: JobKind::Update,
        name: "tunnel",
        run: |engine, _, _| Box::pin(async move { follow_until_connected(&engine).await }),
    }
}

/// Does what the switch says, and lets Caddy serve accordingly. `is_new` is for a switch that
/// somebody has just used, because Caddy treats some headers differently with it.
async fn follow(engine: &Engine, is_new: bool) -> Result<TunnelState> {
    let before = status(engine.cx.db.read()).await?;
    let now = engine.tunnel.look(&engine.cx).await?;
    // If this fails, the next repair does it.
    if is_new || before.is_used != now.is_used {
        engine.apply_routes(LOCAL_SERVER).await?;
    }
    // Waiting does not help against a problem of the whole tunnel, such as a wrong token.
    let is_stuck = now.problems.iter().any(|problem| problem.host.is_none());
    Ok(if is_stuck { TunnelState::Off } else { now.state })
}

/// While the tunnel is away, only the program on this server is asked again. That costs nothing at
/// Cloudflare, and nothing at all while the tunnel is connected or off.
async fn look_after(engine: &Engine) -> Result<()> {
    follow(engine, false).await?;
    for _ in 0..10 {
        if status(engine.cx.db.read()).await?.state != TunnelState::Connecting {
            break;
        }
        sleep(Duration::from_secs(5)).await;
        if engine.tunnel.state().await? == TunnelState::Connected {
            follow(engine, false).await?;
        }
    }
    Ok(())
}

/// A tunnel needs a few seconds to connect. The person who switched it on is waiting for it.
async fn follow_until_connected(engine: &Engine) -> Result<()> {
    for attempt in 0..10 {
        if follow(engine, attempt == 0).await? != TunnelState::Connecting {
            break;
        }
        sleep(Duration::from_secs(2)).await;
    }
    Ok(())
}
