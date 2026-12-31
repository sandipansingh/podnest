//! A port on this computer that leads to a database on the server.

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::interval,
};
use tokio_tungstenite::tungstenite::Message;

use crate::{
    api::{Client, Tunnel},
    ui::note,
};

/// Serves until the program ends. Only programs on this computer can connect.
pub async fn serve(listener: TcpListener, client: Arc<Client>, database_id: String, name: String) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // Too many open files, most likely. Some of them close soon.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let (client, id, name) = (client.clone(), database_id.clone(), name.clone());
        tokio::spawn(async move {
            match client.tunnel(&id).await {
                // An app that ends just drops its connections.
                Ok(tunnel) => drop(carry(stream, tunnel).await),
                Err(error) => note(format!("podnest: no tunnel to {name}: {error:#}")),
            }
        });
    }
}

/// Passes bytes on, both ways, until one side ends.
async fn carry(stream: TcpStream, tunnel: Tunnel) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let (mut from_app, mut to_app) = stream.into_split();
    let (mut to_server, mut from_server) = tunnel.split();
    let up = async {
        let mut bytes = vec![0; 32 * 1024];
        // Proxies close connections that say nothing for a while.
        let mut alive = interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                count = from_app.read(&mut bytes) => match count? {
                    0 => return anyhow::Ok(()),
                    count => to_server.send(Message::binary(bytes[..count].to_vec())).await?,
                },
                _ = alive.tick() => to_server.send(Message::Ping(Vec::new().into())).await?,
            }
        }
    };
    let down = async {
        while let Some(message) = from_server.next().await {
            match message? {
                Message::Binary(bytes) => to_app.write_all(&bytes).await?,
                Message::Close(_) => break,
                _ => {}
            }
        }
        anyhow::Ok(())
    };
    let result = tokio::select! { result = up => result, result = down => result };
    let _ = to_server.close().await;
    let _ = to_app.shutdown().await;
    result
}
