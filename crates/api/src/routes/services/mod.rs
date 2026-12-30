//! Services: apps, databases, Compose stacks and one-click services, with their settings.

use axum::http::Method;
use podnest_core::LogLine;
use podnest_db::kinds::{ScopeType, ServiceKind, SourceKind, VolumeKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::{
    Routes,
    later::{self, Id},
};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Service {
    pub id: String,
    pub environment_id: String,
    pub project_id: String,
    pub server_id: String,
    pub kind: ServiceKind,
    pub name: String,
    pub slug: String,
    /// The address that always shows the live deploy
    pub url: Option<String>,
    pub settings: Value,
    pub source: Option<Source>,
    pub live_deploy_id: Option<String>,
    pub auto_deploy_paused_at: Option<i64>,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Source {
    pub kind: SourceKind,
    pub connection_id: Option<String>,
    /// The Git address, `owner/name` for GitHub, or the image name
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub tag_pattern: Option<String>,
    pub root_dir: String,
    pub watch_paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewService {
    pub environment_id: String,
    /// Empty means the server Podnest runs on
    pub server_id: Option<String>,
    pub kind: ServiceKind,
    pub name: String,
    pub source: Option<Source>,
    pub settings: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditService {
    pub name: Option<String>,
    pub source: Option<Source>,
    pub settings: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MoveService {
    pub server_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EnvVar {
    pub id: String,
    pub name: String,
    /// Empty if it is secret
    pub value: Option<String>,
    pub secret: bool,
    pub build_time: bool,
    pub scope_type: ScopeType,
    pub scope_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewEnvVar {
    pub name: String,
    pub value: String,
    /// On by default
    pub secret: Option<bool>,
    /// On by default
    pub build_time: Option<bool>,
    /// The service by default
    pub scope_type: Option<ScopeType>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditEnvVar {
    pub value: Option<String>,
    pub secret: Option<bool>,
    pub build_time: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Domain {
    pub id: String,
    pub host: String,
    pub path: String,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
    pub certificate_id: Option<String>,
    pub headers: Value,
    pub access_rules: Value,
    pub status: String,
    /// What to add at the DNS provider
    pub dns_record: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDomain {
    pub host: String,
    pub path: Option<String>,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditDomain {
    pub path: Option<String>,
    pub port: Option<i64>,
    pub redirect_to: Option<String>,
    pub certificate_id: Option<String>,
    pub headers: Option<Value>,
    pub access_rules: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Volume {
    pub id: String,
    pub name: String,
    pub mount_path: String,
    pub kind: VolumeKind,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewVolume {
    pub name: String,
    pub mount_path: String,
    pub kind: VolumeKind,
    /// Only for a file
    pub content: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditVolume {
    pub name: Option<String>,
    pub mount_path: Option<String>,
    pub content: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Cron {
    pub id: String,
    pub name: String,
    pub schedule: String,
    pub time_zone: String,
    pub command: String,
    pub run_if_missed: bool,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewCron {
    pub name: String,
    pub schedule: String,
    pub time_zone: Option<String>,
    pub command: String,
    pub run_if_missed: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EditCron {
    pub name: Option<String>,
    pub schedule: Option<String>,
    pub time_zone: Option<String>,
    pub command: Option<String>,
    pub run_if_missed: Option<bool>,
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct DeployHook {
    pub id: String,
    pub name: String,
    pub last_used_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewDeployHook {
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct MadeDeployHook {
    pub id: String,
    /// Shown only this once
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FileEntry {
    pub path: String,
    pub folder: bool,
    pub size_bytes: i64,
    pub changed_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct NewFile {
    pub path: String,
    pub content_base64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Usage {
    pub at: i64,
    pub cpu_milli: i64,
    pub memory_bytes: i64,
    pub disk_bytes: i64,
    pub net_in: i64,
    pub net_out: i64,
}

pub fn routes() -> Routes {
    let base = "/services/{id}";
    let at = |end: &str| format!("{base}{end}");
    Routes::new()
        .planned(later::crud::<Service, NewService, EditService>("/services", "services"))
        .planned([
            later::act::<Id>(Method::POST, &at("/restart"), "Restart without a deploy"),
            later::act::<Id>(Method::POST, &at("/stop"), "Stop"),
            later::act::<Id>(Method::POST, &at("/start"), "Start again"),
            later::change::<MoveService, Id>(Method::POST, &at("/move"), "Move to another server"),
            later::live::<LogLine>(&at("/logs"), "Log lines as they come"),
            later::list::<Usage>(&at("/usage"), "Memory, CPU, disk and network over time"),
            later::read::<serde_json::Value>(&at("/terminal"), "A terminal, as a WebSocket"),
        ])
        .planned(later::crud::<EnvVar, NewEnvVar, EditEnvVar>(&at("/env-vars"), "env vars"))
        .planned(later::crud::<Domain, NewDomain, EditDomain>(&at("/domains"), "domains"))
        .planned(later::crud::<Volume, NewVolume, EditVolume>(&at("/volumes"), "volumes"))
        .planned(later::crud::<Cron, NewCron, EditCron>(&at("/crons"), "scheduled tasks"))
        .planned([
            later::list::<DeployHook>(&at("/deploy-hooks"), "Addresses that start a deploy"),
            later::change::<NewDeployHook, MadeDeployHook>(
                Method::POST,
                &at("/deploy-hooks"),
                "Create a deploy hook",
            ),
            later::act::<Id>(Method::DELETE, &at("/deploy-hooks/{item}"), "Delete a deploy hook"),
            later::list::<FileEntry>(&at("/files"), "Files in a folder of the service"),
            later::change::<NewFile, Id>(Method::POST, &at("/files"), "Upload a file"),
            later::act::<Id>(Method::DELETE, &at("/files"), "Delete a file"),
        ])
}
