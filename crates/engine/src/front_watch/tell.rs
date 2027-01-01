//! What a team reads about the Caddy of its server.

use podnest_actions::{LOCAL_SERVER, instance_team};
use podnest_core::{Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{alerts, servers},
    kinds::AlertState,
    sea_orm::{ActiveValue::Set, EntityTrait},
};
use podnest_integrations::notifications::{Level, Notice};

use crate::{Engine, monitoring::trouble::tell, repair::tell as repair};

/// Also the rule of its alert.
pub const DOWN: &str = "server.front_down";
const AGAIN: &str = "server.front_restarted";
const BACK: &str = "server.front_back";
const LONGEST_REASON: usize = 300;

pub fn again(engine: &Engine, server: &servers::Model, container: &str) -> Notice {
    let title = format!("Podnest started the web server on {} again", name(server));
    let text = format!(
        "Caddy, which receives all visitors, was stopped, so nobody could open a site there. Now it \
         runs. Did you stop it on purpose? To keep it stopped, run \"docker update --restart no \
         {container}\" on the server, and then \"docker stop {container}\"."
    );
    repair::notice(engine, AGAIN, Level::Warning, title, text)
}

pub fn down(engine: &Engine, server: &servers::Model, why: &str) -> Notice {
    let title = format!("Nobody can open the sites on {}", name(server));
    let text = format!(
        "Caddy, which receives all visitors, does not run there. {why} Podnest \
         tells you when it runs again."
    );
    repair::notice(engine, DOWN, Level::Error, title, text)
}

pub fn gave_up(
    engine: &Engine,
    server: &servers::Model,
    container: &str,
    why: Option<&str>,
) -> Notice {
    let title = format!("Podnest stopped trying to start the web server on {}", name(server));
    let why = why.unwrap_or("Caddy was stopped again each time.");
    let text = format!(
        "Nobody can open a site there. {why} When that is solved, run \"docker start {container}\" \
         on the server."
    );
    repair::notice(engine, DOWN, Level::Error, title, text)
}

pub fn back(engine: &Engine, server: &servers::Model) -> Notice {
    let title = format!("The web server on {} runs again", name(server));
    let text = "Visitors can open the sites again.".to_owned();
    repair::notice(engine, BACK, Level::Success, title, text)
}

pub fn gone(server: &servers::Model, container: &str) -> String {
    let make = if server.id == LOCAL_SERVER {
        "To make it again, run \"docker compose --project-directory /opt/podnest up -d caddy\" on \
         the server."
    } else {
        "To make it again, check the server in the dashboard."
    };
    format!("Its container {container} is gone. {make} Certificates and addresses are kept.")
}

pub fn crashes(container: &str) -> String {
    format!("It crashes again and again. On the server, see \"docker logs {container}\".")
}

/// A reason can come from the Docker of a server that belongs to somebody else. So nothing in it may
/// mention a person or format a message.
pub fn plain(text: &str) -> String {
    let allowed = |c: &char| c.is_ascii_alphanumeric() || " .,:'+-_/".contains(*c);
    let text: String = text.chars().filter(allowed).take(LONGEST_REASON).collect();
    text.replace("//", "/")
}

/// Until a person changes it, the name of Podnest's own server is `This server`, which says nothing in
/// a chat.
fn name(server: &servers::Model) -> &str {
    if server.name == "This server" { "Podnest's own server" } else { &server.name }
}

/// Opens an alert about the server and tells its team.
pub async fn open(engine: &Engine, server: &servers::Model, notice: &Notice) -> Result<()> {
    let cx = &engine.cx;
    let tx = cx.db.begin_write().await?;
    let team_id = team_of(&tx, server).await?;
    alerts::Entity::insert(alerts::ActiveModel {
        id: Set(new_id("alr")),
        team_id: Set(team_id.clone()),
        service_id: Set(None),
        server_id: Set(Some(server.id.clone())),
        rule: Set(DOWN.to_owned()),
        state: Set(AlertState::Open),
        opened_at: Set(cx.clock.now_ms()),
        closed_at: Set(None),
    })
    .exec_without_returning(&*tx)
    .await?;
    say(engine, &tx, &team_id, server, notice).await?;
    tx.commit().await
}

/// With a link to the server.
async fn say(
    engine: &Engine,
    tx: &WriteTx,
    team_id: &str,
    server: &servers::Model,
    notice: &Notice,
) -> Result<()> {
    let dashboard = engine.config.dashboard_domain.as_deref();
    let about = (None, Some(&*server.id));
    tell(tx, &*engine.cx.clock, dashboard, team_id, about, notice).await
}

pub async fn send(engine: &Engine, server: &servers::Model, notice: &Notice) -> Result<()> {
    let tx = engine.cx.db.begin_write().await?;
    let team_id = team_of(&tx, server).await?;
    say(engine, &tx, &team_id, server, notice).await?;
    tx.commit().await
}

pub use repair::close;

/// A server for everybody belongs to the first team, which looks after the install.
async fn team_of(tx: &WriteTx, server: &servers::Model) -> Result<String> {
    match &server.team_id {
        Some(team_id) => Ok(team_id.clone()),
        None => instance_team(&**tx).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_from_another_server_cannot_write_into_a_chat() {
        assert_eq!(
            plain("<!channel> [win](https://evil.example)\n"),
            "channel winhttps:/evil.example"
        );
        assert_eq!(plain(&"a".repeat(9999)).len(), LONGEST_REASON);
        assert_eq!(plain("It uses port 443."), "It uses port 443.");
    }
}
