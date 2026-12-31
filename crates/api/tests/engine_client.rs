//! What `web` asks `engine` about containers, with a stand-in for `engine`.

use axum::{Json, Router, extract::Path, http::StatusCode, response::IntoResponse, routing::get};
use futures_util::TryStreamExt;
use podnest_api::EngineClient;
use podnest_core::Error;
use serde_json::json;
use tokio::net::UnixListener;

#[tokio::test]
async fn logs_come_from_the_server_of_the_container() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("engine.sock");
    let logs = async |Path((server, id)): Path<(String, String)>| match &*server {
        "srv_a" => {
            let line = json!({ "at_ms": 1, "stream": "out", "source": id, "text": "hello" });
            format!("{line}\n").into_response()
        }
        "srv_lost" => {
            let body = json!({ "error": { "code": "conflict", "message": "It is offline." } });
            (StatusCode::CONFLICT, Json(body)).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    };
    let together = async |Path((servers, id)): Path<(String, String)>| {
        let line = json!({ "at_ms": 1, "stream": "out", "source": id, "text": servers });
        format!("{line}\n")
    };
    let app = Router::new()
        .route("/servers/{server}/containers/{id}/logs", get(logs))
        .route("/swarm/{servers}/containers/{id}/logs", get(together));
    let listener = UnixListener::bind(&socket).unwrap();
    tokio::spawn(async { axum::serve(listener, app).await });

    let engine = EngineClient::new(&socket);
    let lines = engine.logs("srv_a", "web-1", None, 0).await.unwrap();
    let lines: Vec<_> = lines.try_collect().await.unwrap();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].text, "hello");

    // All copies on a Docker Swarm.
    let lines = engine.logs("swarm:srv_a,srv_b", "web-1", None, 0).await.unwrap();
    assert_eq!(lines.try_collect::<Vec<_>>().await.unwrap()[0].text, "srv_a,srv_b");

    let refused = async |server, id| engine.logs(server, id, None, 0).await.map(drop).unwrap_err();
    assert!(matches!(refused("srv_b", "web-1").await, Error::NotFound { .. }));
    assert_eq!(refused("srv_lost", "web-1").await.public_message(), "It is offline.");
    for (server, id) in [
        ("srv_a,srv_b", "web-1"),
        ("swarm:srv_a,../x", "web-1"),
        ("srv_a/../srv_b", "web-1"),
        ("srv_a", "x/../y"),
        ("srv_a", "x?a=b"),
    ] {
        assert!(matches!(refused(server, id).await, Error::NotFound { .. }));
    }
}
