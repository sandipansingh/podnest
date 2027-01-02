use podnest_actions::areas::{deploys::DeployEnv, previews, services::Found};
use podnest_core::Result;

use crate::{Engine, deploy::facts};

/// Puts the address and the number of a preview into the values that only previews get. Says whether
/// it changed one.
pub(crate) async fn fill_vars(engine: &Engine, found: &Found, env: &mut DeployEnv) -> Result<bool> {
    let url = facts::address(engine, engine.cx.db.read(), found)
        .await?
        .map(|host| format!("https://{host}"));
    previews::fill_vars(engine.cx.db.read(), found, env, url.as_deref()).await
}
