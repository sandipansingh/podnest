//! The shapes of answers, errors and lists in the standard.

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use podnest_core::Error;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{ApiError, AppState};

/// The most that one page holds.
const MOST: u64 = 100;

pub fn scim_json(status: StatusCode, body: &Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/scim+json")], body.to_string()).into_response()
}

/// An error in the standard's shape. The provider shows its text to the company's administrator.
#[derive(Debug)]
pub struct ScimError {
    error: Error,
    kind: Option<&'static str>,
}

impl ScimError {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self { error: Error::invalid("", message), kind: Some(kind) }
    }
}

impl<E: Into<Error>> From<E> for ScimError {
    fn from(error: E) -> Self {
        let error = error.into();
        let kind = match error {
            Error::Invalid { .. } => Some("invalidValue"),
            Error::Conflict { .. } => Some("uniqueness"),
            _ => None,
        };
        Self { error, kind }
    }
}

/// Not with `From`, because `ApiError` is no `Error`.
pub fn body_error(ApiError(error): ApiError) -> ScimError {
    ScimError { error, kind: Some("invalidSyntax") }
}

impl IntoResponse for ScimError {
    fn into_response(self) -> Response {
        if matches!(self.error, Error::Internal(_)) {
            tracing::error!("{}", self.error);
        }
        let status = self.error.status();
        let mut body = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "status": status.to_string(),
            "detail": match self.error {
                Error::SignedOut => "This token is not valid.".to_owned(),
                _ => self.error.public_message(),
            },
        });
        if let Some(kind) = self.kind {
            body["scimType"] = json!(kind);
        }
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        scim_json(status, &body)
    }
}

pub fn location(state: &AppState, path: &str) -> String {
    let path = format!("{}/scim/v2{path}", crate::BASE);
    match &state.config.dashboard_domain {
        Some(domain) => format!("https://{domain}{path}"),
        None => path,
    }
}

/// What can stand after `?` in the address of a list or of one thing.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Wanted {
    pub filter: Option<String>,
    start_index: Option<i64>,
    count: Option<i64>,
    /// Names with commas between them. Only these are sent.
    attributes: Option<String>,
    /// These are left out.
    excluded_attributes: Option<String>,
}

impl Wanted {
    /// The first row of the page, counted from 1, and how many. Numbers that are too small count as the smallest.
    pub fn page(&self) -> (u64, u64) {
        let start = self.start_index.unwrap_or(1).max(1);
        let count = self.count.unwrap_or(MOST as i64).max(0);
        (start as u64, (count as u64).min(MOST))
    }

    pub fn has(&self, name: &str) -> bool {
        let named = |list: &str| {
            // `members.value` also asks for `members`.
            let first = |one: &str| one.trim().split('.').next().unwrap_or_default().to_lowercase();
            list.split(',').any(|one| first(one) == name.to_lowercase())
        };
        match (&self.attributes, &self.excluded_attributes) {
            (Some(only), _) => named(only),
            (None, Some(without)) => !named(without),
            (None, None) => true,
        }
    }

    /// Leaves out what was not asked for.
    pub fn trim(&self, resource: Map<String, Value>) -> Value {
        let always = |name: &str| name == "id" || name == "schemas";
        resource.into_iter().filter(|(name, _)| always(name) || self.has(name)).collect()
    }
}

pub fn list(resources: Vec<Value>, total: u64, start: u64) -> Response {
    let body = json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
        "totalResults": total,
        "startIndex": start,
        "itemsPerPage": resources.len(),
        "Resources": resources,
    });
    scim_json(StatusCode::OK, &body)
}
