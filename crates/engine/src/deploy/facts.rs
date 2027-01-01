//! What an app and its build get from Podnest as env vars, next to those of the person.

use std::collections::{BTreeMap, BTreeSet};

use podnest_actions::areas::{
    base_domains::Bases,
    deploys::DeployEnv,
    services::{AppSettings, BuildMethod, Found, Reach, free_domain},
};
use podnest_core::Result;
use podnest_db::{
    entities::{deploys, domains, servers},
    sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder},
};

use super::log::Writer;
use crate::{Engine, build::OUTPUT_DIR};

/// Where visitors find the app, with `https://`.
pub(crate) const URL: &str = "PODNEST_URL";
pub(crate) const COMMIT: &str = "PODNEST_COMMIT";
/// Or the tag.
pub(crate) const BRANCH: &str = "PODNEST_BRANCH";
/// The name of the server where a container runs. Builds do not get it: one image can run on
/// several servers.
pub(crate) const SERVER: &str = "PODNEST_SERVER";

/// Those that are known, and that the person did not set to something else. None of them is secret.
pub(crate) async fn of(
    engine: &Engine,
    found: &Found,
    row: &deploys::Model,
    env: &DeployEnv,
) -> Result<BTreeMap<String, String>> {
    let known = [
        (
            URL,
            address(engine, engine.cx.db.read(), found)
                .await?
                .map(|host| format!("https://{host}")),
        ),
        (COMMIT, row.commit_sha.clone()),
        (BRANCH, row.branch.clone()),
    ];
    Ok(known
        .into_iter()
        .filter(|(name, _)| !env.contains_key(*name))
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect())
}

/// The names of the env vars that the build sees and that are not secret.
pub(crate) fn open(env: &DeployEnv) -> BTreeSet<String> {
    let open = env.iter().filter(|(_, var)| var.build_time && !var.secret);
    open.map(|(name, _)| name.clone()).collect()
}

/// The name that a person gave the server where the app runs. None if they set the env var
/// themselves.
pub(crate) async fn server(
    engine: &Engine,
    found: &Found,
    env: &DeployEnv,
) -> Result<Option<String>> {
    if env.contains_key(SERVER) {
        return Ok(None);
    }
    let id = &found.service.server_id;
    let server = servers::Entity::find_by_id(id).one(engine.cx.db.read()).await?;
    Ok(server.map(|server| server.name))
}

/// The commands and the folder from the settings, under the names that Railpack or Nixpacks know.
/// An env var of the person with such a name goes before them, and the log says so.
pub(crate) async fn commands(
    settings: &AppSettings,
    env: &DeployEnv,
    log: &Writer,
) -> BTreeMap<String, String> {
    let (all, unused) = commands_among(settings, env);
    for name in unused {
        log.say(&format!("The env var {name} goes before the one in the settings")).await;
    }
    all
}

fn commands_among(
    settings: &AppSettings,
    env: &DeployEnv,
) -> (BTreeMap<String, String>, Vec<&'static str>) {
    let names: [(&Option<String>, &[&'static str]); 3] = match settings.build {
        BuildMethod::Nixpacks => [
            (&settings.install_command, &["NIXPACKS_INSTALL_CMD"]),
            (&settings.build_command, &["NIXPACKS_BUILD_CMD"]),
            (&settings.output_dir, &[OUTPUT_DIR]),
        ],
        _ => [
            (&settings.install_command, &["RAILPACK_INSTALL_CMD"]),
            (&settings.build_command, &["RAILPACK_BUILD_CMD"]),
            // The second one is for a website without a `package.json`.
            (&settings.output_dir, &["RAILPACK_SPA_OUTPUT_DIR", "RAILPACK_STATIC_FILE_ROOT"]),
        ],
    };
    let (mut all, mut unused) = (BTreeMap::new(), vec![]);
    for (value, names) in names {
        let Some(value) = value else { continue };
        for name in names {
            // Only Podnest itself reads this one.
            let is_theirs = *name != OUTPUT_DIR;
            if is_theirs && env.get(*name).is_some_and(|own| own.build_time) {
                unused.push(*name);
            } else {
                // Railpack puts its commands between two of these as they are.
                let value = match name.strip_prefix("RAILPACK_") {
                    Some(rest) if rest.ends_with("_CMD") => value.replace('\'', r"'\''"),
                    _ => value.clone(),
                };
                all.insert((*name).to_owned(), value);
            }
        }
    }
    (all, unused)
}

/// The app's oldest own domain, or else the one below the base domain of its project, or else the
/// address that it has by itself.
/// None if visitors cannot open it, or if it is on another server and has no domain.
pub(super) async fn address(
    engine: &Engine,
    db: &impl ConnectionTrait,
    found: &Found,
) -> Result<Option<String>> {
    if Reach::of(&found.service) != Reach::Public {
        return Ok(None);
    }
    let own = domains::Entity::find()
        .filter(domains::Column::ServiceId.eq(&found.service.id))
        // The other states wait for the person to prove that the domain is theirs.
        .filter(domains::Column::Status.eq("active"))
        .filter(domains::Column::IsOff.eq(false))
        .filter(domains::Column::RedirectTo.is_null())
        .filter(domains::Column::Path.eq("/"))
        // Such as `*.shop.com`, which nobody can open.
        .filter(domains::Column::Host.not_like("*.%"))
        .order_by_asc(domains::Column::Id)
        .one(db)
        .await?;
    let every = free_domain(engine.config.apps_domain.as_deref(), &found.service.server_id);
    let below_base = Bases::load(db).await?.address(&found.service);
    Ok(own
        .map(|domain| domain.host)
        .or(below_base)
        .or_else(|| every.map(|domain| format!("{}.{domain}", found.service.slug))))
}

#[cfg(test)]
mod tests {
    use podnest_actions::areas::deploys::EnvValue;

    use super::*;

    #[test]
    fn the_commands_get_the_names_of_the_builder() {
        let with = |build, env: DeployEnv| {
            let settings = AppSettings {
                build,
                build_command: Some("echo 'a'".into()),
                output_dir: Some("out".into()),
                ..AppSettings::default()
            };
            let (all, unused) = commands_among(&settings, &env);
            let command =
                all.iter().find(|(name, _)| name.ends_with("_CMD")).map(|(_, value)| value.clone());
            (all.into_keys().collect::<Vec<_>>(), unused, command)
        };
        let railpack =
            ["RAILPACK_BUILD_CMD", "RAILPACK_SPA_OUTPUT_DIR", "RAILPACK_STATIC_FILE_ROOT"];
        for build in [BuildMethod::Auto, BuildMethod::Railpack] {
            let (names, _, command) = with(build, DeployEnv::new());
            assert_eq!(names, railpack);
            assert_eq!(command.unwrap(), r"echo '\''a'\''");
        }
        let (names, _, command) = with(BuildMethod::Nixpacks, DeployEnv::new());
        assert_eq!(names, ["NIXPACKS_BUILD_CMD", OUTPUT_DIR]);
        assert_eq!(command.unwrap(), "echo 'a'");

        let own = |name: &str, build_time| {
            let value = EnvValue {
                value: "x".into(),
                build_time,
                secret: false,
                store: None,
                database: None,
                template: None,
            };
            [(name.to_owned(), value)].into()
        };
        let (names, unused, _) = with(BuildMethod::Auto, own("RAILPACK_BUILD_CMD", true));
        assert_eq!((&names[..], &unused[..]), (&railpack.map(String::from)[1..], &railpack[..1]));
        let (names, unused, _) = with(BuildMethod::Nixpacks, own(OUTPUT_DIR, true));
        assert_eq!((names.len(), unused.len()), (2, 0));
        // The build does not see this one.
        assert_eq!(with(BuildMethod::Auto, own("RAILPACK_BUILD_CMD", false)).0, railpack);
    }
}
