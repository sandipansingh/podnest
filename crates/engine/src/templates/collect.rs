//! Finds the templates that may be listed. `build.rs` puts them into the program.

use std::{fs, path::Path};

use serde_json::Value;

/// What a listed template may ask for. The others need power over the server, which Compose files
/// do not get.
const ALLOWED: [&str; 1] = ["ports"];

/// The definitions as JSON, one per template, in the order of their names. `folder` is `templates/`.
///
/// Only those whose last start test passed for the version that is in the catalog now.
pub fn collect(folder: &Path) -> Result<Vec<String>, String> {
    let checks = folder.join("checks");
    let found = fs::read_dir(&checks).map_err(|error| format!("{}: {error}", checks.display()))?;
    let mut names: Vec<_> = found
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".json").map(str::to_owned))
        .collect();
    names.sort();
    let mut listed = Vec::new();
    for name in names {
        let check = read(&checks.join(format!("{name}.json")))?;
        let own = folder.join("catalog").join(&name);
        if check["ok"] != true || !own.exists() {
            continue;
        }
        let mut template = read(&own.join("template.json"))?;
        let needs = template["needs"].as_array().cloned().unwrap_or_default();
        let allowed = |need: &Value| ALLOWED.iter().any(|allowed| need == allowed);
        if template["version"] != check["version"] || !needs.iter().all(allowed) {
            continue;
        }
        template["compose"] = text(&own.join("compose.yaml"))?.into();
        template["checked_at"] = check["checked_at"].clone();
        let memory = check["memory_mb"].as_object();
        let uses = memory.map_or(0, |parts| parts.values().filter_map(Value::as_u64).sum::<u64>());
        if uses > 0 {
            template["uses_mb"] = uses.into();
        }
        listed.push(template.to_string());
    }
    Ok(listed)
}

fn text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn read(path: &Path) -> Result<Value, String> {
    serde_json::from_str(&text(path)?).map_err(|error| format!("{}: {error}", path.display()))
}
