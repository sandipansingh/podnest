//! Teams, their people, roles, invites and limits.

use axum::http::Method;
use podnest_db::kinds::ScopeType;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Team {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub require_sso: bool,
    pub logo: Option<String>,
    pub colors: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewTeam {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditTeam {
    pub name: Option<String>,
    pub require_sso: Option<bool>,
    pub logo: Option<String>,
    pub colors: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Member {
    pub id: String,
    pub team_id: String,
    pub user_id: String,
    pub email: String,
    pub name: String,
    pub role_id: String,
    /// Empty means the whole team
    pub project_id: Option<String>,
    /// Empty means every environment
    pub environment_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewMember {
    pub team_id: String,
    pub user_id: String,
    pub role_id: String,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditMember {
    pub role_id: Option<String>,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Invite {
    pub id: String,
    pub team_id: String,
    pub email: String,
    pub role_id: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewInvite {
    pub team_id: String,
    pub email: String,
    pub role_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MadeInvite {
    pub id: String,
    /// Shown only this once
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct AcceptInvite {
    pub token: String,
    pub name: String,
    pub password: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Role {
    pub id: String,
    /// Empty for the built-in roles
    pub team_id: Option<String>,
    pub name: String,
    pub permissions: Vec<String>,
    pub built_in: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewRole {
    pub team_id: String,
    pub name: String,
    pub permissions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditRole {
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Limit {
    pub id: String,
    pub scope_type: ScopeType,
    pub scope_id: String,
    pub cpu_milli: Option<i64>,
    pub memory_mb: Option<i64>,
    pub disk_mb: Option<i64>,
    pub services_max: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditLimit {
    pub cpu_milli: Option<i64>,
    pub memory_mb: Option<i64>,
    pub disk_mb: Option<i64>,
    pub services_max: Option<i64>,
}

pub fn routes() -> Routes {
    Routes::new()
        .planned(later::crud::<Team, NewTeam, EditTeam>("/teams", "teams"))
        .planned(later::crud::<Member, NewMember, EditMember>("/members", "members"))
        .planned(later::crud::<Role, NewRole, EditRole>("/roles", "roles"))
        .planned(later::crud::<Limit, Limit, EditLimit>("/limits", "limits"))
        .planned([
            later::list::<Invite>("/invites", "Open invites"),
            later::change::<NewInvite, MadeInvite>(Method::POST, "/invites", "Invite someone"),
            later::act::<Id>(Method::DELETE, "/invites/{id}", "Take an invite back"),
            later::change::<AcceptInvite, Id>(
                Method::POST,
                "/sign-in/invite",
                "Join with an invite",
            ),
        ])
}
