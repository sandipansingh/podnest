//! What this server can do. Some providers ask before they send anyone.

use axum::{extract::State, http::StatusCode, response::Response};
use serde_json::{Value, json};
use utoipa_axum::routes;

use super::{
    answer::{list, location, scim_json},
    caller::ScimCaller,
};
use crate::{AppState, Routes};

pub fn routes(routes: Routes) -> Routes {
    routes.read(routes!(config)).read(routes!(resource_types)).read(routes!(schemas))
}

/// What this SCIM server can do
#[utoipa::path(get, path = "/scim/v2/ServiceProviderConfig", operation_id = "read_scim_config",
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn config(State(state): State<AppState>, _caller: ScimCaller) -> Response {
    let no = json!({ "supported": false });
    let body = json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "patch": { "supported": true },
        "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
        "filter": { "supported": true, "maxResults": 100 },
        "changePassword": no,
        "sort": no,
        "etag": no,
        "authenticationSchemes": [{
            "type": "oauthbearertoken",
            "name": "Token",
            "description": "A SCIM token from the team's settings",
        }],
        "meta": {
            "resourceType": "ServiceProviderConfig",
            "location": location(&state, "/ServiceProviderConfig"),
        },
    });
    scim_json(StatusCode::OK, &body)
}

/// What can be sent by SCIM
#[utoipa::path(get, path = "/scim/v2/ResourceTypes", operation_id = "list_scim_resource_types",
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn resource_types(State(state): State<AppState>, _caller: ScimCaller) -> Response {
    let kinds = ["User", "Group"].map(|name| {
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"],
            "id": name,
            "name": name,
            "endpoint": format!("/{name}s"),
            "schema": format!("urn:ietf:params:scim:schemas:core:2.0:{name}"),
            "meta": {
                "resourceType": "ResourceType",
                "location": location(&state, &format!("/ResourceTypes/{name}")),
            },
        })
    });
    list(kinds.into(), 2, 1)
}

/// The attributes that this SCIM server keeps
#[utoipa::path(get, path = "/scim/v2/Schemas", operation_id = "list_scim_schemas",
    responses((status = 200, body = Value, content_type = "application/scim+json")))]
async fn schemas(State(state): State<AppState>, _caller: ScimCaller) -> Response {
    let user = [
        field("userName", "string", true, "server"),
        field("externalId", "string", false, "none"),
        field("displayName", "string", false, "none"),
        field("active", "boolean", false, "none"),
        parts("name", false, &["givenName", "familyName"]),
        parts("emails", true, &["value", "type"]),
    ];
    let group = [
        field("displayName", "string", true, "server"),
        field("externalId", "string", false, "none"),
        parts("members", true, &["value", "display"]),
    ];
    let schema = |name: &str, attributes: Vec<Value>| {
        let id = format!("urn:ietf:params:scim:schemas:core:2.0:{name}");
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Schema"],
            "id": id,
            "name": name,
            "attributes": attributes,
            "meta": {
                "resourceType": "Schema",
                "location": location(&state, &format!("/Schemas/{id}")),
            },
        })
    };
    list(vec![schema("User", user.into()), schema("Group", group.into())], 2, 1)
}

fn field(name: &str, kind: &str, required: bool, uniqueness: &str) -> Value {
    json!({
        "name": name,
        "type": kind,
        "multiValued": false,
        "required": required,
        "caseExact": name == "externalId",
        "mutability": "readWrite",
        "returned": "default",
        "uniqueness": uniqueness,
    })
}

fn parts(name: &str, many: bool, parts: &[&str]) -> Value {
    let mut whole = field(name, "complex", false, "none");
    whole["multiValued"] = json!(many);
    whole["subAttributes"] =
        parts.iter().map(|part| field(part, "string", false, "none")).collect();
    whole
}
