//! `podnest doctor`: finds problems with the server, and fixes what Podnest can fix by itself.

use anyhow::Result;
use clap::Args;
use serde::Deserialize;
use serde_json::Value;

use crate::{
    api::{Client, has_code, part},
    target,
    ui::{confirm, say},
};

#[derive(Args)]
pub struct Doctor {
    /// Fix what Podnest can fix by itself. Asks before each one
    #[arg(long)]
    fix: bool,
    /// Do not ask
    #[arg(long, short, requires = "fix")]
    yes: bool,
}

#[derive(Deserialize)]
struct Version {
    version: String,
    engine: Engine,
}

#[derive(Deserialize)]
struct Engine {
    status: String,
    message: Option<String>,
}

#[derive(Deserialize)]
struct Finding {
    name: String,
    ok: bool,
    message: String,
    fix: Option<String>,
    #[serde(default)]
    can_fix: bool,
}

pub async fn doctor(args: Doctor) -> Result<u8> {
    let client = target::client()?;
    let Some(mut problems) = connection(&client).await else { return Ok(1) };
    match findings(&client).await? {
        None => {}
        Some(mut found) => {
            if args.fix && fix(&client, &found, args.yes).await? {
                say("\nLooking again …");
                found = findings(&client).await?.unwrap_or_default();
            }
            let open: Vec<_> = found.iter().filter(|one| !one.ok).collect();
            problems += open.len();
            let can_fix = open.iter().any(|one| one.can_fix);
            if can_fix && !args.fix {
                say("\nPodnest can fix some of this by itself: podnest doctor --fix");
            } else if args.fix && !can_fix && !open.is_empty() {
                say("\nPodnest cannot fix this by itself. What to do is written above.");
            }
        }
    }
    match problems {
        0 => say("\nNo problems found."),
        1 => say("\n1 problem left."),
        _ => say(format!("\n{problems} problems left.")),
    }
    Ok(u8::from(problems > 0))
}

/// How many problems there are on the way to the server. `None` if nothing more can be asked.
async fn connection(client: &Client) -> Option<usize> {
    if let Err(error) = client.get::<Value>("/system/health").await {
        bad(&error.to_string());
        say("    Is the server on, and does the address lead to it? Is a firewall in the way?");
        return None;
    }
    good(&format!("{} answers.", client.url()));
    let version: Version = match client.get("/system/version").await {
        Ok(version) => version,
        Err(error) => {
            bad(&error.to_string());
            return None;
        }
    };
    good("The API key is valid.");
    let own = env!("CARGO_PKG_VERSION");
    if version.version == own {
        good(&format!("The server and this program are both version {own}."));
    } else {
        say(format!("  - The server is version {}, this program is {own}.", version.version));
    }
    if version.engine.status == "ok" {
        good("The part that builds and runs apps works.");
        return Some(0);
    }
    bad(&version.engine.message.unwrap_or(version.engine.status));
    Some(1)
}

/// What the server finds when it looks at itself. `None` if it cannot say.
async fn findings(client: &Client) -> Result<Option<Vec<Finding>>> {
    let found: Vec<Finding> = match client.get("/system/doctor").await {
        Ok(found) => found,
        Err(error) if has_code(&error, "not_built_yet") || has_code(&error, "forbidden") => {
            say(format!("  - The server's checks of itself: {error}"));
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    for one in &found {
        if one.ok {
            good(&one.message);
        } else {
            bad(&one.message);
            if let Some(fix) = &one.fix {
                say(format!("    {fix}"));
            }
        }
    }
    Ok(Some(found))
}

/// Whether anything was changed.
async fn fix(client: &Client, found: &[Finding], yes: bool) -> Result<bool> {
    let mut changed = false;
    for one in found.iter().filter(|one| !one.ok && one.can_fix) {
        let what = one.fix.as_deref().unwrap_or(&one.message);
        if let Err(error) = confirm(yes, &format!("{what} Do it now?")) {
            say(error.to_string());
            continue;
        }
        let done = client.post(&format!("/system/doctor/{}/fix", part(&one.name)), None).await;
        match done {
            Ok(_) => {
                changed = true;
                good(&format!("Done: {what}"));
            }
            // The other fixes may still work.
            Err(error) => bad(&error.to_string()),
        }
    }
    Ok(changed)
}

fn good(text: &str) {
    say(format!("  ✓ {text}"));
}

fn bad(text: &str) {
    say(format!("  ✗ {text}"));
}
