//! The history as a file. It is read and sent in parts, so that a long one needs no more memory.

use std::fmt::Write;

use axum::{
    body::Body,
    extract::State,
    http::header,
    response::{IntoResponse, Response},
};
use futures_util::stream;
use jiff::Timestamp;
use podnest_core::{OrInternal, Result};
use podnest_db::{
    Db,
    entities::audit_events,
    sea_orm::{ColumnTrait, QueryFilter, QueryOrder, QuerySelect, Select},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::history::{AuditEvent, Search, describe};
use crate::{ApiError, AppState, Caller, Query};

const AT_ONCE: u64 = 500;
const COLUMNS: &str = "sequence,time,team_id,actor_type,actor_id,actor_name,action,target_type,\
    target_id,before,after,ip,id,previous_fingerprint,fingerprint";

#[derive(Clone, Copy, Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// For a spreadsheet.
    #[default]
    Csv,
    /// One record as JSON in each line.
    Json,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FormatQuery {
    /// `csv`, which is the default, or `json` with one record in each line.
    #[serde(default)]
    #[param(inline, required = false)]
    pub format: Format,
}

/// The fingerprints let others check that nobody changed a record later.
#[derive(Serialize)]
struct Exported {
    #[serde(flatten)]
    event: AuditEvent,
    previous_fingerprint: String,
    fingerprint: String,
}

/// The audit log as a file, oldest first
#[utoipa::path(get, path = "/audit-events/export", operation_id = "export_audit_events",
    params(FormatQuery, Search),
    responses((status = 200, content((String = "text/csv"), (String = "application/x-ndjson")))))]
pub async fn export(
    State(state): State<AppState>,
    caller: Caller,
    Query(FormatQuery { format }): Query<FormatQuery>,
    Query(search): Query<Search>,
) -> Result<Response, ApiError> {
    let db = state.cx.db.clone();
    let rows = search.rows(&db, &caller).await?;
    let first = match format {
        Format::Csv => Some(format!("{COLUMNS}\r\n")),
        Format::Json => None,
    };
    // An error in the middle breaks the download off, so nobody takes half a log for all of it.
    let parts = stream::try_unfold((Some(0), first), move |(after, first)| {
        let (db, rows) = (db.clone(), rows.clone());
        async move {
            if let Some(first) = first {
                return Ok(Some((first, (after, None))));
            }
            let Some(after) = after else { return Ok(None) };
            let (text, after) = part(&db, rows, after, format).await?;
            Ok::<_, podnest_core::Error>(Some((text, (after, None))))
        }
    });
    let (kind, name) = match format {
        Format::Csv => ("text/csv; charset=utf-8", "audit-log.csv"),
        Format::Json => ("application/x-ndjson", "audit-log.ndjson"),
    };
    let headers = [
        (header::CONTENT_TYPE, kind.to_owned()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        (header::CACHE_CONTROL, "no-store".to_owned()),
    ];
    Ok((headers, Body::from_stream(parts)).into_response())
}

/// The next records as text, and where to go on. That is empty after the last ones.
async fn part(
    db: &Db,
    rows: Select<audit_events::Entity>,
    after: i64,
    format: Format,
) -> Result<(String, Option<i64>)> {
    let rows = rows
        .filter(audit_events::Column::Sequence.gt(after))
        .order_by_asc(audit_events::Column::Sequence)
        .limit(AT_ONCE)
        .all(db.read())
        .await?;
    let full = rows.len() as u64 == AT_ONCE;
    let next = rows.last().map(|row| row.sequence).filter(|_| full);
    let prints: Vec<_> = rows
        .iter()
        .map(|row| (row.previous_fingerprint.clone(), row.fingerprint.clone()))
        .collect();
    let mut text = String::new();
    for (event, (previous_fingerprint, fingerprint)) in
        describe(db, rows).await?.into_iter().zip(prints)
    {
        let row = Exported { event, previous_fingerprint, fingerprint };
        match format {
            Format::Csv => csv(&row, &mut text)?,
            Format::Json => {
                text.push_str(&serde_json::to_string(&row).internal()?);
                text.push('\n');
            }
        }
    }
    Ok((text, next))
}

fn csv(row: &Exported, text: &mut String) -> Result<()> {
    let event = &row.event;
    let time = Timestamp::from_millisecond(event.at).internal()?;
    let json = |value: &Option<serde_json::Value>| value.as_ref().map(ToString::to_string);
    let _ = write!(text, "{},{time:.3}", event.sequence);
    for value in [
        event.team_id.as_deref(),
        Some(event.actor_type.as_str()),
        event.actor_id.as_deref(),
        event.actor_name.as_deref(),
        Some(event.action.as_str()),
        Some(event.target_type.as_str()),
        event.target_id.as_deref(),
        json(&event.before).as_deref(),
        json(&event.after).as_deref(),
        event.ip.as_deref(),
        Some(event.id.as_str()),
        Some(row.previous_fingerprint.as_str()),
        Some(row.fingerprint.as_str()),
    ] {
        text.push(',');
        cell(value.unwrap_or_default(), text);
    }
    text.push_str("\r\n");
    Ok(())
}

fn cell(value: &str, text: &mut String) {
    // Spreadsheets run a cell that starts with one of these as a formula. People choose some of
    // these values, such as their own name.
    let formula = value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']);
    if !formula && !value.contains([',', '"', '\r', '\n']) {
        text.push_str(value);
        return;
    }
    text.push('"');
    if formula {
        text.push('\'');
    }
    text.push_str(&value.replace('"', "\"\""));
    text.push('"');
}
