//! `podnest db`: opens a database on this computer, for programs such as TablePlus or psql.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use clap::Args;
use tokio::net::TcpListener;

use crate::{
    api::{Connection, Environment},
    rewrite::Route,
    target::{client, database_by_name},
    tunnel,
    ui::{confirm, say, table},
};

#[derive(Args)]
pub struct Db {
    /// The database: its name or ID
    name: String,
    /// The port on this computer. Without it, the database's usual one, or another if that is in
    /// use
    #[arg(long, short)]
    port: Option<u16>,
    /// Open the production database without asking
    #[arg(long, short)]
    yes: bool,
}

pub async fn db(Db { name, port, yes }: Db) -> Result<()> {
    let client = client()?;
    let database = database_by_name(&client, &name).await?;
    let connection: Connection =
        client.get(&format!("/databases/{}/connection", database.id)).await?;
    if connection.is_file {
        bail!("The database {} is a file, so there is no tunnel to it.", database.name);
    }
    let environment: Environment =
        client.get(&format!("/environments/{}", database.environment_id)).await?;
    if environment.kind == "production" {
        confirm(
            yes,
            &format!(
                "{} is the production database. What you change in it is changed for real. Open it?",
                database.name
            ),
        )?;
    }

    let listener = listen(port, connection.port).await?;
    let local = listener.local_addr()?.port();
    say(format!("{} is open on this computer. Press Ctrl+C to close it.\n", database.name));
    let Connection { host, port, username, database_name, url_without_password: url, .. } =
        connection;
    let rows = [
        ("Host", Some("127.0.0.1".to_owned())),
        ("Port", Some(local.to_string())),
        ("Username", username),
        ("Database name", database_name),
        ("Address", Route { host: &host, port, local }.here(&url)),
    ];
    let rows = rows.into_iter().filter_map(|(name, value)| Some(vec![name.to_owned(), value?]));
    table(&rows.collect::<Vec<_>>());

    tokio::select! {
        () = tunnel::serve(listener, Arc::new(client), database.id, database.name) => {}
        pressed = tokio::signal::ctrl_c() => pressed?,
    }
    Ok(())
}

/// Takes the port that was asked for and no other, because a program is set to it.
async fn listen(asked: Option<u16>, usual: u16) -> Result<TcpListener> {
    if let Some(port) = asked {
        return TcpListener::bind(("127.0.0.1", port)).await.with_context(|| {
            format!("Port {port} on this computer can't be used. Choose another one with --port")
        });
    }
    match TcpListener::bind(("127.0.0.1", usual)).await {
        Ok(listener) => Ok(listener),
        Err(_) => Ok(TcpListener::bind("127.0.0.1:0").await?),
    }
}
