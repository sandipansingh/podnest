//! Looks for the usual problems of a server. Each check is quick and changes nothing.

use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

use podnest_actions::areas::servers::OFFLINE;
use podnest_core::{Config, Result};
use podnest_db::{
    entities::{jobs, servers},
    kinds::JobState,
    sea_orm::{ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use tokio::{net::lookup_host, time::timeout};
use utoipa::ToSchema;

use super::{UpdateStatus, fix};
use crate::{AppState, engine_client::EngineHealth};

/// Builds can take long, and the next one waits for them.
const LONG_WAIT: Duration = Duration::from_secs(30 * 60);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);

/// One thing that was checked.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Finding {
    /// Always the same word for the same check, such as `disk_space`.
    pub name: String,
    pub ok: bool,
    /// What was found, for people.
    pub message: String,
    /// What to do about it. Empty if nothing is wrong.
    pub fix: Option<String>,
    /// Whether Podnest can do that by itself, with `POST /system/doctor/{name}/fix`.
    pub can_fix: bool,
    /// Whether it is doing that now.
    #[serde(default)]
    pub fixing: bool,
}

fn good(name: &str, message: impl Into<String>) -> Finding {
    Finding {
        name: name.to_owned(),
        ok: true,
        message: message.into(),
        fix: None,
        can_fix: false,
        fixing: false,
    }
}

fn bad(name: &str, message: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding { ok: false, fix: Some(fix.into()), ..good(name, message) }
}

/// `team_id` is the first team. Servers of other teams are not its business.
pub async fn look(state: &AppState, team_id: &str) -> Result<Vec<Finding>> {
    let config = &state.config;
    let apps = config.apps_domain.as_ref().map(|domain| format!("podnest-check.{domain}"));
    let (health, dashboard, apps) = tokio::join!(
        state.engine.health(),
        domain("dashboard_domain", config.dashboard_domain.as_deref()),
        domain("apps_domain", apps.as_deref()),
    );
    let [engine, disk] = engine(&health);
    let mut found = vec![engine, disk];
    // Not every system has this file.
    found.extend(fs::read_to_string("/proc/meminfo").ok().and_then(|text| memory(&text)));
    found.extend(dashboard);
    found.extend(apps);
    found.push(key_file(config));
    found.push(update(last_update(config)));
    found.push(waiting_jobs(state).await?);
    found.push(servers(state, team_id).await?);
    found.extend(fix::findings(state));
    fix::describe(state, &mut found).await?;
    Ok(found)
}

fn engine(health: &EngineHealth) -> [Finding; 2] {
    let why = |usual: &str| health.message.clone().unwrap_or_else(|| usual.to_owned());
    let engine = match health.status.as_str() {
        "ok" | "disk_full" => good("engine", "The part that runs apps works."),
        "docker_unreachable" => bad(
            "engine",
            why("Docker does not answer."),
            "On the server, run \"systemctl restart docker\".",
        ),
        _ => bad(
            "engine",
            why("The part that runs apps does not work."),
            "On the server, run \"docker restart podnest-engine\". If that does not help, see \
             \"docker logs podnest-engine\".",
        ),
    };
    let disk = match health.status.as_str() {
        "ok" => good("disk_space", "There is enough free disk space."),
        "disk_full" => bad(
            "disk_space",
            why("The disk is almost full."),
            "Delete what you no longer need, or give the server a larger disk. \"docker system df\" \
             shows what uses the space.",
        ),
        _ => bad("disk_space", "The disk space is not known.", "First fix the finding \"engine\"."),
    };
    [engine, disk]
}

/// `text` is `/proc/meminfo`, which shows the whole server also inside a container.
fn memory(text: &str) -> Option<Finding> {
    let mb = |name: &str| -> Option<u64> {
        let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        Some(line.split_whitespace().next()?.parse::<u64>().ok()? / 1024)
    };
    let (total, free, swap) = (mb("MemTotal")?, mb("MemAvailable")?, mb("SwapTotal")?);
    Some(if total < 900 {
        let message = format!("The server has {total} MB of memory. Podnest needs 1 GB.");
        bad("memory", message, "Use a server with more memory.")
    } else if free * 20 < total {
        let message = format!("Only {free} of {total} MB of memory are free.");
        bad("memory", message, "Stop apps you do not need, or use a server with more memory.")
    } else if total < 3900 && swap == 0 {
        let message = format!("The server has {total} MB of memory and no swap.");
        let fix = "Add 2 GB of swap, so that one large build cannot take everything down.";
        bad("memory", message, fix)
    } else {
        good("memory", format!("{free} of {total} MB of memory are free."))
    })
}

/// Nothing to check if the domain is not set, as in development.
async fn domain(name: &str, domain: Option<&str>) -> Option<Finding> {
    let domain = domain?;
    let found = timeout(DNS_TIMEOUT, lookup_host((domain, 443))).await;
    let ip = found.ok().and_then(Result::ok).and_then(|mut found| found.next()).map(|at| at.ip());
    Some(match ip {
        Some(ip) => good(name, format!("{domain} points to {ip}.")),
        None => bad(
            name,
            format!("{domain} points nowhere, so nobody can open it."),
            format!(
                "Where you manage the domain, add an A record for {} with the address of this \
                     server.",
                domain.replace("podnest-check.", "*.")
            ),
        ),
    })
}

fn key_file(config: &Config) -> Finding {
    let file = config.key_file();
    let path = file.display();
    match file.metadata().map(|file| file.permissions().mode() & 0o077) {
        Ok(0) => good("key_file", "The key file is there, and only Podnest can read it."),
        Ok(_) => bad(
            "key_file",
            "Other users of the server can read the key that protects all secrets.",
            format!("On the server, run \"chmod 600 {path}\"."),
        ),
        Err(_) => bad(
            "key_file",
            "The key that protects all secrets is gone.",
            format!("Put your copy back at {path} before you restart Podnest."),
        ),
    }
}

fn last_update(config: &Config) -> Option<UpdateStatus> {
    UpdateStatus::read(config.engine_socket.parent()?, "update", "update")
}

fn update(last: Option<UpdateStatus>) -> Finding {
    match last {
        Some(last) if last.state == "failed" => bad(
            "update",
            format!("The last update failed. {}", last.message),
            "The version from before still runs. To try again, run \"podnest-admin update\" on the \
             server.",
        ),
        _ => good("update", "No update has failed."),
    }
}

async fn waiting_jobs(state: &AppState) -> Result<Finding> {
    let before = state.cx.clock.now_ms() - LONG_WAIT.as_millis() as i64;
    let late = jobs::Entity::find()
        .filter(jobs::Column::State.eq(JobState::Waiting))
        .filter(jobs::Column::RunAt.lt(before))
        .count(state.cx.db.read())
        .await?;
    Ok(if late == 0 {
        good("jobs", "No job waits longer than usual.")
    } else {
        bad(
            "jobs",
            format!("Jobs that wait for more than 30 minutes: {late}."),
            "See if a build hangs, and stop it. Otherwise run \"docker restart podnest-engine\" on \
             the server. The jobs are kept.",
        )
    })
}

async fn servers(state: &AppState, team_id: &str) -> Result<Finding> {
    let lost = servers::Entity::find()
        .filter(servers::Column::Status.eq(OFFLINE))
        .filter(
            Condition::any()
                .add(servers::Column::TeamId.is_null())
                .add(servers::Column::TeamId.eq(team_id)),
        )
        .all(state.cx.db.read())
        .await?;
    let names: Vec<_> = lost.into_iter().map(|server| server.name).collect();
    Ok(if names.is_empty() {
        good("servers", "All servers answer.")
    } else {
        let message = format!("Servers that do not answer: {}.", names.join(", "));
        bad("servers", message, "Open the server's page to see what is wrong with it.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health(status: &str) -> [bool; 2] {
        let health = EngineHealth { status: status.to_owned(), message: None };
        engine(&health).map(|finding| finding.ok)
    }

    #[test]
    fn a_full_disk_is_not_blamed_on_engine() {
        assert_eq!(health("ok"), [true, true]);
        assert_eq!(health("disk_full"), [true, false]);
        assert_eq!(health("docker_unreachable"), [false, false]);
        assert_eq!(health("something new"), [false, false]);
    }

    #[test]
    fn memory_is_judged_by_size_what_is_free_and_swap() {
        let look = |total_mb: u64, free_mb: u64, swap_mb: u64| {
            let text = format!(
                "MemTotal:  {} kB\nMemFree: 5 kB\nMemAvailable: {} kB\nSwapTotal: {} kB\n",
                total_mb * 1024,
                free_mb * 1024,
                swap_mb * 1024
            );
            memory(&text).unwrap()
        };
        assert!(look(2000, 1000, 2048).ok);
        assert!(look(8000, 4000, 0).ok);
        assert!(!look(2000, 1000, 0).ok);
        assert!(!look(8000, 200, 0).ok);
        assert!(!look(512, 400, 2048).ok);
        assert!(memory("MemTotal: many kB").is_none());
    }

    #[tokio::test]
    async fn a_domain_without_a_record_is_found() {
        assert!(domain("dashboard_domain", Some("localhost")).await.unwrap().ok);
        let missing = domain("apps_domain", Some("podnest-check.apps.invalid")).await.unwrap();
        assert!(!missing.ok && missing.fix.unwrap().contains("*.apps.invalid"));
        assert!(domain("apps_domain", None).await.is_none());
    }
}
