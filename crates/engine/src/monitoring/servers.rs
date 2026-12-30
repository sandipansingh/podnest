//! Servers that do not answer. Whether one does is found out by `crate::servers`, which writes it
//! to `servers.status`.

use podnest_core::Result;
use podnest_db::entities::servers;
use podnest_integrations::notifications::Level;

use super::{
    Watch,
    trouble::{Known, Subject, notice, team_of},
};

pub const ONLINE: &str = "online";
pub const OFFLINE: &str = "offline";

pub async fn check(watch: &Watch<'_>, servers: &[servers::Model]) -> Result<()> {
    let known = Known::load(watch, "server.lost").await?;
    for server in servers {
        let (name, subject) = (&server.name, Subject::Server(server.id.clone()));
        match server.status.as_str() {
            OFFLINE if !known.has(&subject) => {
                let Some(team_id) = team_of(watch, server).await? else { continue };
                let title = format!("The server {name} does not answer");
                let text = "Its sites may be down. Podnest keeps trying to reach it.".to_owned();
                let notice = notice(watch, "server.lost", Level::Error, title, text);
                known.open(watch, &team_id, subject, notice).await?;
            }
            ONLINE => {
                let title = format!("The server {name} is back");
                let notice = notice(watch, "server.back", Level::Success, title, String::new());
                known.close(watch, &subject, notice).await?;
            }
            _ => {}
        }
    }
    Ok(())
}
