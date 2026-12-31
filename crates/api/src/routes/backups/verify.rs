use axum::extract::{Path, State};
use podnest_actions::{Ref, areas::backups::VerifyBackup};
use utoipa_axum::routes;

use crate::{
    ApiError, AppState, Caller, ChangeAnswer, Changed, PlanOnly, Query, Routes, later::Id,
};

pub fn add(routes: Routes) -> Routes {
    routes.change::<VerifyBackup>(routes!(verify))
}

/// Check a backup by restoring a copy
///
/// The copy goes into a container of its own, so the real database is not touched. Podnest also does
/// this by itself after every backup. The backup's `check` says how far it is.
#[utoipa::path(post, path = "/backups/{id}/verify", operation_id = "verify_backup",
    params(("id" = String, Path)), responses((status = 200, body = Changed<Id>)))]
async fn verify(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(plan): Query<PlanOnly>,
) -> Result<ChangeAnswer<Ref>, ApiError> {
    caller.change(&state, plan, VerifyBackup { id }).await
}
