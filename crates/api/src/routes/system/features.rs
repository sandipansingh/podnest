//! What this version of Podnest leaves out, so that nobody is offered what would be refused.

use axum::{Json, extract::State};
use podnest_actions::{Feature, Features};
use serde::Serialize;
use serde_json::json;
use utoipa::{
    ToSchema,
    openapi::{OpenApi, path::Operation},
};

use crate::{Answer, AppState, Caller, guard::operations_mut};

#[derive(Debug, Serialize, ToSchema)]
pub struct PlannedFeatures {
    /// They are built, but not ready in this version. What already runs with them goes on
    pub planned: Vec<Feature>,
}

/// The features that this version of Podnest leaves out
#[utoipa::path(get, path = "/system/features", operation_id = "read_planned_features",
    responses((status = 200, body = PlannedFeatures)))]
pub(super) async fn read(State(state): State<AppState>, _: Caller) -> Answer<PlannedFeatures> {
    Ok(Json(PlannedFeatures { planned: state.cx.features.off() }))
}

/// The routes that need a feature, by the name of their operation. With the text, a route still has
/// a use without the feature, and that is it.
fn routes_of(
    feature: Feature,
    features: &Features,
) -> &'static [(&'static str, Option<&'static str>)] {
    match feature {
        // Without both, only the way back is left, and that is what an undo is for.
        Feature::MoveApp | Feature::MoveData
            if !features.has(Feature::MoveApp) && !features.has(Feature::MoveData) =>
        {
            &[("move_service", None)]
        }
        Feature::MoveApp => &[("move_service", Some("here only for what keeps data"))],
        Feature::MoveData => &[("move_service", Some("here only for apps without volumes"))],
        Feature::SeveralServers => {
            &[("change_service_servers", Some("here only to take servers away"))]
        }
        Feature::ServerProtection => &[(
            "change_server_safety",
            Some("here the firewall, SSH and Fail2ban can only be switched back"),
        )],
        Feature::CrowdSec => {
            &[("change_server_safety", Some("here CrowdSec can only be switched off"))]
        }
        Feature::SystemUpdates => &[
            (
                "change_server_safety",
                Some("here no updates are installed, and automatic ones can only be switched off"),
            ),
            ("set_daily_server_look", Some("here it can only be switched off")),
        ],
        Feature::RentServer => &[("rent_server", None), ("list_cloud_choices", None)],
    }
}

/// Writes into the description that `web` sends what is left out. The AI tools read it, and do not
/// use a route that is planned. The saved description stays the same for every version.
pub(crate) fn describe(api: &mut OpenApi, features: &Features) {
    for feature in features.off() {
        for (name, only) in routes_of(feature, features) {
            let mut all = api.paths.paths.values_mut().flat_map(operations_mut);
            let operation = all
                .find(|operation| operation.operation_id.as_deref() == Some(name))
                .expect("a test looks for every route");
            match only {
                Some(only) => limit(operation, only),
                None => {
                    let extensions = operation.extensions.get_or_insert_default();
                    extensions.insert("x-podnest-planned".to_owned(), json!(true));
                }
            }
        }
    }
}

fn limit(operation: &mut Operation, only: &str) {
    let summary = operation.summary.get_or_insert_default();
    summary.push_str("; ");
    summary.push_str(only);
}
