//! Known holes in the programs that the apps of a server run on.

use async_trait::async_trait;
use podnest_core::Result;
use podnest_db::{
    WriteTx,
    queue::{self, JobKind, NewJob},
    sea_orm::ConnectionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use super::{PERMISSION, read_value, save_value, target};
use crate::{Action, Change, Cx, Risk, Target, Undo, areas::settings, register_action};

/// How many holes of one app are listed. The rest is only counted.
pub const MOST_LISTED: usize = 20;

/// From the worst to the least.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
    Unknown,
}

/// A known hole in one program.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
pub struct Hole {
    pub severity: Severity,
    /// Such as `CVE-2026-1234`.
    pub id: String,
    pub program: String,
    pub version: String,
    /// The version that closes it, if there is one.
    pub fixed_in: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScannedApp {
    pub service_id: String,
    pub name: String,
    /// Whether the scanner found any programs it knows. If not, no holes says nothing.
    pub known: bool,
    pub critical: u32,
    pub high: u32,
    pub medium: u32,
    /// Low ones, and those that nobody has judged yet.
    pub other: u32,
    /// How many of all are closed in a newer version.
    pub fixable: u32,
    /// The worst ones, first those that a newer version closes.
    pub worst: Vec<Hole>,
    /// Why it could not be scanned, for people.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImageReport {
    pub at: i64,
    pub apps: Vec<ScannedApp>,
}

fn key(server_id: &str) -> String {
    format!("image_scan:{server_id}")
}

/// The `group_key` of the scans of a server. They run one after the other.
pub fn image_group(server_id: &str) -> String {
    format!("image_scan:{server_id}")
}

/// The last scan, if there was one.
pub async fn read_images(
    db: &impl ConnectionTrait,
    server_id: &str,
) -> Result<Option<ImageReport>> {
    read_value(db, key(server_id)).await
}

/// For `engine`, after a scan.
pub async fn save_images(tx: &WriteTx, server_id: &str, report: &ImageReport) -> Result<()> {
    save_value(tx, key(server_id), report).await
}

/// The setting that stops a deploy whose image has a critical hole that a newer version closes. Off
/// when missing. `settings.change` changes it.
pub const BLOCK_DEPLOYS: &str = "images.block_risky";

pub async fn blocks_deploys(db: &impl ConnectionTrait) -> Result<bool> {
    let on = settings::read(db).await?.remove(BLOCK_DEPLOYS);
    Ok(on == Some(Value::Bool(true)))
}

/// Looks for known holes in the images of all apps that run on a server. Works on every server,
/// because it needs only Docker.
#[derive(Serialize, Deserialize)]
pub struct ScanImages {
    pub server_id: String,
}

register_action!(ScanImages);

#[async_trait]
impl Action for ScanImages {
    const NAME: &'static str = "server_safety.scan_images";
    const PERMISSION: &'static str = PERMISSION;
    const RISK: Risk = Risk::Safe;
    type Output = ();

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        target(&**tx, &self.server_id).await
    }

    async fn preview(&self, _tx: &WriteTx) -> Result<Change> {
        Ok(Change { after: json!({ "scan": "images" }), ..Default::default() })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<((), Undo)> {
        let job = NewJob {
            kind: JobKind::Check,
            payload: json!({ "handler": Self::NAME }),
            server_id: self.server_id.clone(),
            group_key: Some(image_group(&self.server_id)),
            run_at_ms: cx.clock.now_ms(),
        };
        queue::enqueue(tx, job).await?;
        let reason = "A scan changes nothing that could be taken back.".to_owned();
        Ok(((), Undo::Impossible { reason }))
    }
}
