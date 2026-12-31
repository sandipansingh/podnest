use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// The settings of an app. Only what differs from the default is saved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    pub build: BuildMethod,
    pub build_on: BuildPlace,
    /// The text of a `git diff`, which changes the code before each build. It is not secret.
    pub patch: Option<String>,
    /// Replaces the command of the image. It runs in a shell.
    pub start_command: Option<String>,
    /// Runs once in each new version before it goes live, such as database migrations. If it fails,
    /// the old version stays. It runs in a shell, with the app's env vars and network.
    pub before_live_command: Option<String>,
    /// The port the app listens on, also passed as `PORT`. Empty means the one of the image, or 8080.
    pub port: Option<u16>,
    /// A deploy goes live when this address answers with anything below 500.
    pub health_path: String,
    pub health_timeout_seconds: u32,
    pub memory_mb: u64,
    /// 1000 is one processor core. Empty means no limit.
    pub cpu_milli: Option<u64>,
    /// Saves a copy of the app's database before each new version starts. If that fails, the new
    /// version does not start.
    pub save_database: bool,
    /// Watches a new version for its first 10 minutes. If clearly more visitors get server errors
    /// than with the version before, that one goes live again. It needs the app's request log. It
    /// does not happen if the structure of the app's database changed, but Podnest knows only a
    /// database that it runs in the same environment. With another one, leave this off if new
    /// versions change the structure.
    pub undo_on_errors: bool,
}

/// Whose machines do the work of a build.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuildPlace {
    /// The server Podnest runs on.
    #[default]
    Server,
    /// GitHub's machines. The repository needs the file that `GET /services/{id}/github-workflow`
    /// gives.
    Github,
}

/// Every answer with the app holds it, and every deploy keeps a copy.
const LONGEST_PATCH: usize = 64 * 1024;

/// How the code becomes an image.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildMethod {
    /// The repo's `Dockerfile` if there is one, otherwise Railpack.
    #[default]
    Auto,
    Dockerfile {
        path: String,
    },
    /// Serves a folder of finished files.
    Static {
        dir: String,
    },
    Railpack,
    Nixpacks,
    /// Heroku's buildpacks.
    Heroku,
    /// Paketo's buildpacks.
    Paketo,
}

impl BuildMethod {
    /// Whether only the server can build this way, and not GitHub.
    pub fn only_here(&self) -> bool {
        matches!(self, Self::Nixpacks | Self::Heroku | Self::Paketo)
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            build: BuildMethod::Auto,
            build_on: BuildPlace::Server,
            patch: None,
            start_command: None,
            before_live_command: None,
            port: None,
            health_path: "/".to_owned(),
            health_timeout_seconds: 60,
            memory_mb: 512,
            cpu_milli: None,
            save_database: false,
            undo_on_errors: false,
        }
    }
}

impl AppSettings {
    /// Reads and checks saved settings.
    pub fn read(settings: &Value) -> Result<Self> {
        // One at a time, so that the message can name the wrong one.
        for (name, value) in settings.as_object().into_iter().flatten() {
            let one = Value::Object([(name.clone(), value.clone())].into_iter().collect());
            if serde_json::from_value::<Self>(one).is_err() {
                return Err(wrong(name, "It does not exist or has the wrong kind of value."));
            }
        }
        let read: Self = serde_json::from_value(settings.clone())
            .map_err(|_| Error::invalid("settings", "The settings are not valid."))?;
        read.check()?;
        Ok(read)
    }

    fn check(&self) -> Result<()> {
        if self.port == Some(0) {
            return Err(wrong("port", "It must be between 1 and 65535."));
        }
        let path = &self.health_path;
        if !path.starts_with('/') || path.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(wrong("health_path", "It must start with / and have no spaces."));
        }
        if !(1..=3600).contains(&self.health_timeout_seconds) {
            return Err(wrong("health_timeout_seconds", "It must be between 1 and 3600."));
        }
        // Docker refuses less than 6 MB.
        if !(16..=4_194_304).contains(&self.memory_mb) {
            return Err(wrong("memory_mb", "It must be between 16 and 4194304."));
        }
        if self.cpu_milli.is_some_and(|cpu| !(10..=1_024_000).contains(&cpu)) {
            return Err(wrong("cpu_milli", "It must be between 10 and 1024000."));
        }
        if self.start_command.as_deref().is_some_and(|command| command.trim().is_empty()) {
            return Err(wrong("start_command", "It is empty. Remove it to use the default."));
        }
        if self.before_live_command.as_deref().is_some_and(|command| command.trim().is_empty()) {
            return Err(wrong("before_live_command", "It is empty. Remove it to run nothing."));
        }
        if self.patch.as_deref().is_some_and(|patch| patch.trim().is_empty()) {
            return Err(wrong("patch", "It is empty. Remove it to change nothing."));
        }
        if self.patch.as_ref().is_some_and(|patch| patch.len() > LONGEST_PATCH) {
            return Err(wrong("patch", "It may have at most 64 KB."));
        }
        if let BuildMethod::Dockerfile { path } | BuildMethod::Static { dir: path } = &self.build {
            super::source::inside("build", path)?;
        }
        if self.build_on == BuildPlace::Github && self.build.only_here() {
            return Err(wrong(
                "build_on",
                "Nixpacks and buildpacks work only on this server. Build there, or use Railpack.",
            ));
        }
        Ok(())
    }
}

fn wrong(name: &str, why: &str) -> Error {
    Error::invalid(name, format!("The setting {name} cannot be used. {why}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nixpacks_and_buildpacks_build_only_on_the_server() {
        for method in ["nixpacks", "heroku", "paketo"] {
            let on = |place| {
                AppSettings::read(&json!({ "build": { "method": method }, "build_on": place }))
            };
            assert!(on("server").is_ok(), "{method}");
            assert!(on("github").unwrap_err().public_message().contains("only on this server"));
        }
        assert!(AppSettings::read(&json!({ "build_on": "github" })).is_ok());
    }
}
