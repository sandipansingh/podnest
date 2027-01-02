//! The part of sleeping apps in Caddy's config.
//!
//! For each app that may sleep, Caddy notes when somebody visited, and nothing else: each line of
//! its file is only a time. So the age of the file says how long nobody came. That is less than a
//! counter would need, and nothing about a visitor is kept anywhere.
//!
//! While an app sleeps, a small file makes Caddy ask `web` before it passes a request on. Falling
//! asleep and waking up therefore change no config, which could cost another site a request.

use serde_json::{Value, json};

use crate::routes::{ASLEEP, Site, Sleep};

/// One file for each app, named by the ID of its service. In Caddy's own volume, so that it
/// survives a restart.
pub(crate) const VISITS: &str = "/config/podnest/visits";
/// The end of what `monitoring::sites` says it is. If it counted, no app would ever sleep.
const UPTIME_CHECK: &str = "*(uptime check)";
/// A file starts anew at this size, and the one before is kept.
const LARGEST_MB: u64 = 1;

fn log_name(service_id: &str) -> String {
    format!("podnest_visits_{service_id}")
}

fn logger(service_id: &str) -> String {
    format!("http.log.access.{}", log_name(service_id))
}

/// Adds the sites that may sleep to `logs` of the server that shows them. Returns their services.
///
/// A site with a request log names only that one here, and `steps` adds the other for real visits.
pub(crate) fn add_logs(sites: &[&Site], logs: &mut Option<Value>) -> Vec<String> {
    let mut services = Vec::new();
    for site in sites {
        let Some(sleep) = &site.sleep else { continue };
        if !services.contains(&sleep.service_id) {
            services.push(sleep.service_id.clone());
        }
        let logs =
            logs.get_or_insert_with(|| json!({ "logger_names": {}, "skip_unmapped_hosts": true }));
        let names = &mut logs["logger_names"][&site.host];
        if names.is_null() {
            *names = json!([log_name(&sleep.service_id)]);
        }
    }
    services
}

/// Adds the files to the part `logging`.
pub(crate) fn logging(mut logging: Value, services: Vec<String>) -> Value {
    for id in services {
        let delete = || json!({ "filter": "delete" });
        let logs = &mut logging["logs"];
        match logs["default"]["exclude"].as_array_mut() {
            Some(others) => others.push(json!(logger(&id))),
            None => logs["default"]["exclude"] = json!([logger(&id)]),
        }
        logs[log_name(&id)] = json!({
            "include": [logger(&id)],
            "writer": {
                "output": "file",
                "filename": format!("{VISITS}/{id}"),
                "roll_size_mb": LARGEST_MB,
                "roll_keep": 1,
                "roll_gzip": false
            },
            "encoder": {
                "format": "filter",
                "wrap": {
                    "format": "json", "level_key": "", "name_key": "", "message_key": "",
                    "caller_key": ""
                },
                // Everything that Caddy says about a request.
                "fields": {
                    "request": delete(),
                    "resp_headers": delete(),
                    "user_id": delete(),
                    "bytes_read": delete(),
                    "duration": delete(),
                    "size": delete(),
                    "status": delete()
                }
            }
        });
    }
    logging
}

/// What a request passes right before the app, once nothing keeps it out: it counts as a visit, and
/// if the app sleeps, `wake` holds it until the app runs.
pub(crate) fn steps(site: &Site, sleep: &Sleep, wake: Value, parted: bool) -> [Value; 2] {
    let visit = match &site.log {
        Some(_) => json!({
            "handler": "vars",
            "access_logger_names": [request_log(), log_name(&sleep.service_id)]
        }),
        // The name of the host may stand for another app.
        None if parted => json!({
            "handler": "vars",
            "log_skip": false,
            "access_logger_names": [log_name(&sleep.service_id)]
        }),
        None => json!({ "handler": "vars", "log_skip": false }),
    };
    let asleep = format!("{ASLEEP}/{}", sleep.service_id);
    [
        json!({ "handler": "subroute", "routes": [{
            "match": [{ "not": [{ "header": { "User-Agent": [UPTIME_CHECK] } }] }],
            "handle": [visit]
        }]}),
        json!({ "handler": "subroute", "routes": [{
            "match": [{ "file": { "root": "/", "try_files": [asleep] } }],
            "handle": [wake]
        }]}),
    ]
}

fn request_log() -> &'static str {
    crate::request_logs::NAME
}
