//! Usage over hours or days, for a chart. Thirty days are 43,200 samples, so the database puts them
//! together. Apps, databases, Compose projects and servers use the same.

use podnest_core::{Error, Result};
use podnest_db::{
    entities::settings,
    sea_orm::{self, ColumnTrait, EntityTrait, FromQueryResult, QueryFilter, Statement},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::AppState;

const HOUR_MS: i64 = 60 * 60 * 1000;
const MINUTE_MS: i64 = 60 * 1000;
const USUAL_HOURS: i64 = 24;
/// Older samples are removed.
const MOST_HOURS: i64 = 30 * 24;
/// More points than this do not fit on a screen.
const MOST_STEPS: i64 = 120;

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Since {
    /// How many hours back, from 1 to 720, which are 30 days. Without it, 24
    pub hours: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UsageHistory {
    /// Whether Podnest measures at all. It is a switch in the settings, `monitoring.enabled`
    pub on: bool,
    pub from: i64,
    pub to: i64,
    /// How long each step is, in milliseconds. At most 120 steps fill the time
    pub step_ms: i64,
    /// The oldest first. A step without a measurement is left out
    pub items: Vec<UsageStep>,
}

/// What was used in one step
#[derive(Debug, Serialize, FromQueryResult, ToSchema)]
pub struct UsageStep {
    /// When it starts
    pub at: i64,
    /// Thousandths of one core that were busy, on average
    pub cpu_milli: i64,
    /// In the busiest minute
    pub cpu_highest_milli: i64,
    /// On average
    pub memory_bytes: i64,
    pub memory_highest_bytes: i64,
    /// At its fullest. Not measured for services, so always 0
    pub disk_bytes: i64,
    /// What came in during this step. Not measured for servers, so always 0
    pub net_in_bytes: i64,
    pub net_out_bytes: i64,
    /// What a server has: 1000 for each core. Empty for a service
    pub cpu_total_milli: Option<i64>,
    pub memory_total_bytes: Option<i64>,
    pub disk_total_bytes: Option<i64>,
}

#[derive(Clone, Copy)]
pub enum Of {
    Service,
    Server,
}

/// The network counter of a service is one for all its servers. It only goes up, and starts again
/// with `engine`. A minute in which it went down counts as nothing, because what is left of it is
/// not known.
fn sql(of: Of) -> String {
    let column = match of {
        Of::Service => "service_id",
        Of::Server => "server_id",
    };
    let grown = |name: &str| {
        format!(
            "CASE WHEN {name} > LAG({name}) OVER (ORDER BY at) \
             THEN {name} - LAG({name}) OVER (ORDER BY at) ELSE 0 END"
        )
    };
    let (net_in, net_out) = (grown("net_in"), grown("net_out"));
    format!(
        "SELECT (at / $1) * $1 AS at, \
         CAST(AVG(cpu_milli) AS BIGINT) AS cpu_milli, \
         MAX(cpu_milli) AS cpu_highest_milli, \
         CAST(AVG(memory_bytes) AS BIGINT) AS memory_bytes, \
         MAX(memory_bytes) AS memory_highest_bytes, \
         MAX(disk_bytes) AS disk_bytes, \
         CAST(SUM(grown_in) AS BIGINT) AS net_in_bytes, \
         CAST(SUM(grown_out) AS BIGINT) AS net_out_bytes, \
         MAX(cpu_total_milli) AS cpu_total_milli, \
         MAX(memory_total_bytes) AS memory_total_bytes, \
         MAX(disk_total_bytes) AS disk_total_bytes \
         FROM (SELECT at AS at, cpu_milli, memory_bytes, disk_bytes, cpu_total_milli, \
         memory_total_bytes, disk_total_bytes, {net_in} AS grown_in, {net_out} AS grown_out \
         FROM usage_samples WHERE {column} = $2 AND at >= $3) AS samples \
         GROUP BY (samples.at / $1) * $1 ORDER BY 1"
    )
}

/// Ask for the right `usage.read` before.
pub async fn read(state: &AppState, of: Of, id: &str, since: &Since) -> Result<UsageHistory> {
    let hours = since.hours.unwrap_or(USUAL_HOURS);
    if !(1..=MOST_HOURS).contains(&hours) {
        return Err(Error::invalid("hours", format!("It has to be from 1 to {MOST_HOURS}.")));
    }
    let to = state.cx.clock.now_ms();
    let from = to - hours * HOUR_MS;
    let step_ms = ((hours * 60 + MOST_STEPS - 1) / MOST_STEPS) * MINUTE_MS;
    let setting = settings::Entity::find()
        .filter(settings::Column::Key.eq("monitoring.enabled"))
        .one(state.cx.db.read())
        .await?;
    let on = setting.and_then(|row| row.value).is_some_and(|value| value.0 == true);
    let db = state.cx.db.usage();
    let values = [step_ms.into(), id.into(), from.into()];
    let query = Statement::from_sql_and_values(db.get_database_backend(), sql(of), values);
    let items = UsageStep::find_by_statement(query).all(db).await?;
    Ok(UsageHistory { on, from, to, step_ms, items })
}
