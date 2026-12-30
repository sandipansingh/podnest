//! Builds without a Dockerfile. Railpack looks at the code and writes a plan, and BuildKit follows
//! the plan with Railpack's frontend.

use std::{path::Path, time::Duration};

use podnest_core::Result;

use super::{BuildRequest, Recipe, buildkit::Work, failed, fingerprint, output::BuildLog};

/// Version 0.46.2. It holds both the program and the frontend.
pub const IMAGE: &str = "ghcr.io/railwayapp/railpack-frontend:v0.46.2@sha256:89ecf01c32063c9b554e775e6dd47e35bc27f8645edb00350d6ed1caf0585a0a";

const PLAN: &str = "railpack-plan.json";
/// It may have to download the tool that knows the versions of each language.
const LONGEST_PLAN: Duration = Duration::from_secs(5 * 60);

pub async fn recipe(
    work: &Work,
    image: &str,
    root: &Path,
    req: &BuildRequest,
    log: &BuildLog,
) -> Result<Recipe> {
    let mut command = vec![
        "/railpack".into(),
        "prepare".into(),
        "/podnest/app".into(),
        format!("--plan-out=/podnest/{PLAN}"),
    ];
    let mut env = vec![];
    for (name, value) in &req.env {
        if name.contains('.') {
            log.say(&format!("{name} is not available in the build, because its name has a dot"))
                .await;
            continue;
        }
        // Only the name, so that Railpack takes the value from its surroundings. With "NAME=" it
        // would leave out an empty one.
        command.push(format!("--env={name}"));
        env.push(format!("{name}={}", value.expose()));
    }
    let result = format!("/podnest/{PLAN}");
    let prepare = work.run_apart(image, command, env, root, &result, log);
    let plan = tokio::time::timeout(LONGEST_PLAN, prepare)
        .await
        .map_err(|_| failed("Railpack took over 5 minutes to look at this app."))??
        .ok_or_else(|| {
            failed(
                "Railpack could not work out how to build this app. The build log says why. \
                 Adding a Dockerfile always works.",
            )
        })?;
    Ok(Recipe {
        context: root.to_owned(),
        extra: vec![(PLAN, plan)],
        args: vec![
            "--frontend=gateway.v0".into(),
            format!("--opt=source={image}"),
            "--local=context=app".into(),
            "--local=dockerfile=extra".into(),
            // Makes BuildKit run the steps again when a value changed.
            format!("--opt=build-arg:secrets-hash={}", fingerprint(&req.env)),
            format!("--opt=build-arg:cache-key={}", req.image.split(':').next().unwrap_or("")),
        ],
        asks_for_secrets: false,
    })
}
