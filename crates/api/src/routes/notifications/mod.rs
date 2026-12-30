//! Where messages go, and open alerts.

use axum::http::Method;
use podnest_db::kinds::AlertState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NotificationTarget {
    pub id: String,
    pub team_id: String,
    pub provider: String,
    pub name: String,
    pub events: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewNotificationTarget {
    pub team_id: String,
    pub provider: String,
    pub name: String,
    /// The fields that `GET /providers` names
    pub settings: Value,
    pub events: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditNotificationTarget {
    pub name: Option<String>,
    pub settings: Option<Value>,
    pub events: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Alert {
    pub id: String,
    pub team_id: String,
    pub service_id: Option<String>,
    pub server_id: Option<String>,
    pub rule: String,
    pub state: AlertState,
    pub opened_at: i64,
    pub closed_at: Option<i64>,
}

pub fn routes() -> Routes {
    Routes::new()
        .planned(later::crud::<NotificationTarget, NewNotificationTarget, EditNotificationTarget>(
            "/notification-targets",
            "places for messages",
        ))
        .planned([
            later::act::<Id>(
                Method::POST,
                "/notification-targets/{id}/test",
                "Send a test message",
            ),
            later::list::<Alert>("/alerts", "Alerts, newest first"),
        ])
}
