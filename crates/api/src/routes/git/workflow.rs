//! The file that a repository needs so that GitHub can build its app.

use axum::{
    Json,
    extract::{Path, State},
};
use podnest_actions::areas::{
    connections::{find_in_team, open, read_settings},
    github_builds::WORKFLOW,
    services::{BuildPlace, Found, SourceSpec},
};
use podnest_core::{Error, OrInternal};
use podnest_db::kinds::SourceKind;
use podnest_integrations::git::GitHost;
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::ToSchema;
use utoipa_axum::routes;

use crate::{Answer, AppState, Caller, Routes, routes::connections::room};

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct GithubWorkflow {
    /// Where the file belongs in the repository
    pub path: String,
    pub content: String,
    /// Opens the file on GitHub, filled in and ready to save. It must be on the main branch and on
    /// the branch that is deployed
    pub add_url: String,
}

pub fn routes(routes: Routes) -> Routes {
    routes.read(routes!(github_workflow)).read(routes!(build_place))
}

/// In kB. A server with "4 GB" shows a little less than that.
const SMALL: u64 = 3_500_000;

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct BestBuildPlace {
    pub build_on: BuildPlace,
}

/// Where a new app from GitHub is best built. It is GitHub if this server has less than 4 GB of
/// memory
#[utoipa::path(get, path = "/git/build-place", operation_id = "best_build_place",
    responses((status = 200, body = BestBuildPlace)))]
async fn build_place(_: Caller) -> Answer<BestBuildPlace> {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    Ok(Json(BestBuildPlace { build_on: place(&info) }))
}

/// `info` is the text of `/proc/meminfo`, which shows the whole machine also in a container.
fn place(info: &str) -> BuildPlace {
    let total = info.lines().find_map(|line| line.strip_prefix("MemTotal:"));
    let total = total.and_then(|text| text.trim().strip_suffix(" kB")?.parse::<u64>().ok());
    if total.is_some_and(|total| total < SMALL) { BuildPlace::Github } else { BuildPlace::Server }
}

/// The file that lets GitHub build this app. It is the same for every app of a repository
#[utoipa::path(get, path = "/services/{id}/github-workflow", operation_id = "github_workflow",
    params(("id" = String, Path)), responses((status = 200, body = GithubWorkflow)))]
async fn github_workflow(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Answer<GithubWorkflow> {
    let db = state.cx.db.read();
    let found = Found::find_active(db, &id).await?;
    caller.require("services.read", &found.target())?;
    let domain = state.config.dashboard_domain.as_deref().ok_or_else(|| {
        Error::conflict("Podnest needs a domain first, so that GitHub can send it the image.")
    })?;
    let source = SourceSpec::find(db, &id).await?;
    let source = source.filter(|source| source.kind == SourceKind::Github);
    let Some((connection, repo, branch)) =
        source.and_then(|source| Some((source.connection_id?, source.repo?, source.branch)))
    else {
        let message = "Only an app from a GitHub connection can be built on GitHub.";
        return Err(Error::conflict(message).into());
    };
    let connection = find_in_team(db, &found.place.project.team_id, &connection).await?;
    let branch = match branch {
        Some(branch) => branch,
        None => {
            let asked = async { open::<dyn GitHost>(&state.cx, &connection).await?.repos().await };
            let repos = room::ask(&connection.team_id, room::LONGEST_LIST, asked).await?;
            let own = repos.into_iter().find(|own| own.name.eq_ignore_ascii_case(&repo));
            own.and_then(|own| own.default_branch).unwrap_or_else(|| "main".to_owned())
        }
    };
    let settings = read_settings(&state.cx.secrets, &connection)?;
    let web = settings.get("url").map_or("https://github.com", |url| url.expose());
    let path = format!(".github/workflows/{WORKFLOW}");
    let content = include_str!("podnest.yml").replace("DOMAIN", domain);
    let mut add_url = Url::parse(web).internal()?;
    // The dashboard makes it a link.
    if !matches!(add_url.scheme(), "http" | "https") {
        return Err(Error::invalid("url", "This is not a web address.").into());
    }
    add_url
        .path_segments_mut()
        .map_err(|()| Error::invalid("url", "This address cannot have a path."))?
        .pop_if_empty()
        .extend(repo.split('/'))
        .push("new")
        .extend(branch.split('/'));
    add_url.query_pairs_mut().append_pair("filename", &path).append_pair("value", &content);
    Ok(Json(GithubWorkflow { path, content, add_url: add_url.into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_servers_leave_builds_to_github() {
        let with = |total: &str| place(&format!("MemTotal:  {total} kB\nMemFree:  1 kB\n"));
        assert_eq!(with("2014520"), BuildPlace::Github);
        // Sold as 4 GB.
        assert_eq!(with("3911392"), BuildPlace::Server);
        assert_eq!(place(""), BuildPlace::Server);
    }
}
