use axum::{
    body::Body,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use podnest_actions::{
    ActorKind, Outcome,
    areas::backups::{DownloadBackup, FILE_ENDING, file_name, with_ending},
};
use podnest_core::Error;
use podnest_db::{entities::backups, sea_orm::EntityTrait};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::routes;

use crate::{ApiError, AppState, Caller, Query, Routes, routes::inspect::engine};

pub fn add(routes: Routes) -> Routes {
    routes.read(routes!(download))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct DownloadOptions {
    /// Only say whether it could be downloaded. The answer is empty, and nothing is in the history
    check: Option<bool>,
}

/// Download a backup
///
/// The data as it was in the database, in the form of the database's own tools, or a tar archive with
/// a folder for each volume. One database inside a Compose project is a file of its own tools, or a zip
/// archive if the server holds several. **It is not encrypted any more.** So this needs the permission to restore
/// backups and to change the database, or the files of volumes, and it is in the history. An AI cannot
/// use it. If the connection breaks off, the file is not complete.
#[utoipa::path(get, path = "/backups/{id}/download", operation_id = "download_backup",
    params(("id" = String, Path), DownloadOptions),
    responses((status = 200, body = Vec<u8>, content_type = "application/octet-stream"),
        (status = 204, description = "It could be downloaded")))]
async fn download(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(options): Query<DownloadOptions>,
) -> Result<Response, ApiError> {
    let action = DownloadBackup { id };
    let checked = podnest_actions::preview(&state.cx, &caller.actor, action.clone()).await;
    if let Err(error) = checked {
        if matches!(error, Error::Forbidden { .. }) {
            // Tried for real, so that the refusal is recorded.
            podnest_actions::run(&state.cx, &caller.actor, action).await?;
        }
        return Err(error.into());
    }
    if caller.actor.kind == ActorKind::Mcp {
        // Nobody approves a GET.
        let message = "An AI cannot download backups, because they hold all the data.";
        return Ok(crate::answer::error(403, "forbidden", message, None));
    }
    if options.check == Some(true) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let db = state.cx.db.read();
    let row = backups::Entity::find_by_id(&action.id).one(db).await?;
    let name = file_name(db, &row.ok_or_else(|| Error::not_found("backup"))?).await?;
    let address = format!("/backups/{}/content", action.id);
    let answer = engine::open(&state.config.engine_socket, &address).await?;
    let ending = answer.headers().get(FILE_ENDING).and_then(|ending| ending.to_str().ok());
    let name = with_ending(&name, ending);
    // Written down before the first byte leaves.
    let written = podnest_actions::run(&state.cx, &caller.actor, action).await?;
    if !matches!(written, Outcome::Done { .. }) {
        return Err(Error::conflict("This download needs an approval.").into());
    }
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
        (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'".to_owned()),
        (header::CACHE_CONTROL, "no-store".to_owned()),
    ];
    Ok((headers, Body::new(answer.into_body())).into_response())
}
