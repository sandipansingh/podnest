use podnest_core::Result;
use podnest_db::WriteTx;
use serde::Serialize;

use super::RunImport;
use crate::Cx;

#[derive(Default)]
pub struct Made {
    pub items: Vec<Item>,
    pub project_ids: Vec<String>,
}

/// One line of the preview, and of the record afterwards.
#[derive(Debug, Serialize)]
pub struct Item {}

pub async fn all(_run: &RunImport, _tx: &WriteTx, _cx: Option<&Cx>) -> Result<Made> {
    Ok(Made::default())
}
