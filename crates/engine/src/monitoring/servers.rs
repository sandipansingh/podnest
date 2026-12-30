//! Servers that do not answer. Whether one does is found out by `crate::servers`, which writes it
//! to `servers.status`.

use podnest_core::Result;
use podnest_db::entities::servers;
use podnest_integrations::notifications::Level;

use super::{
    Watch,
    trouble::{Known, Subject, notice, team_of},
};

pub const OFFLINE: &str = "offline";
/// Added, but never connected yet.
const WAITING: &str = "waiting";

/// Podnest's own server has a status of its own, because it needs no connection.
pub fn answers(server: &servers::Model) -> bool {
    server.status != OFFLINE && server.status != WAITING
}

pub async fn check(watch: &Watch<'_>, servers: &[servers::Model]) -> Result<()> {
    let known = Known::load(watch, "server.lost").await?;
    for server in servers {
        let (name, subject) = (&server.name, Subject::Server(server.id.clone()));
        if server.status == OFFLINE {
            let Some(team_id) = team_of(watch, server).await? else { continue };
            let title = format!("The server {name} does not answer");
            let text = "Its sites may be down. Podnest keeps trying to reach it.".to_owned();
            let notice = notice(watch, "server.lost", Level::Error, title, text);
            known.open(watch, &team_id, subject, notice).await?;
        } else if answers(server) {
            let title = format!("The server {name} is back");
            let notice = notice(watch, "server.back", Level::Success, title, String::new());
            known.close(watch, &subject, notice).await?;
        }
    }
    Ok(())
}
