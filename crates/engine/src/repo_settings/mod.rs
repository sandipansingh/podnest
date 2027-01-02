//! Settings of an app as a file in its repository, so that they change together with the code.
//!
//! The file is called `podnest.toml` and lies in the app's root folder. It has the names of the
//! app's settings, such as:
//!
//! ```toml
//! start_command = "node server.js"
//! before_live_command = "npm run migrate"
//! health_path = "/health"
//! memory_mb = 256
//! build = { method = "dockerfile", path = "Dockerfile.web" }
//! ```
//!
//! What it says goes before the settings saved in Podnest, and only for the deploys of that commit.
//! Whoever can push writes this file, and may have no account here. So it can only name what is in
//! `ALLOWED`, and never give an app more memory or processor than its saved settings do.

use std::{
    io::Read,
    path::{Path, PathBuf},
};

use podnest_actions::areas::{
    env_vars::expected::{Expected, FILES, names_in},
    services::AppSettings,
};
use podnest_core::{Error, Result};
use serde_json::{Map, Value, json};

pub const FILE: &str = "podnest.toml";
const LARGEST: u64 = 64 * 1024;

/// A new setting is not allowed by itself. Before you add one, think of a stranger's pull request.
const ALLOWED: [&str; 12] = [
    "build",
    "install_command",
    "build_command",
    "output_dir",
    "start_command",
    "before_live_command",
    "after_live_command",
    "port",
    "health_path",
    "health_timeout_seconds",
    "memory_mb",
    "cpu_milli",
];

/// Changes the settings to what the file says, and returns the names of those it sets. Without a
/// file, nothing changes.
pub fn apply(code: &Path, root_dir: &str, settings: &mut AppSettings) -> Result<Vec<String>> {
    let Some(text) = read(code, root_dir)? else { return Ok(vec![]) };
    let file: Map<String, Value> = toml::from_str(&text).map_err(|error| {
        let before = error.span().and_then(|span| text.get(..span.start)).unwrap_or_default();
        let line = before.matches('\n').count() + 1;
        wrong(&format!("line {line} is not valid TOML: {}", error.message()))
    })?;
    for name in file.keys() {
        if ["env", "env_vars", "environment", "secrets", "variables"].contains(&name.as_str()) {
            return Err(wrong(
                "env vars cannot be set here, because everyone who sees the code could read them. \
                 Set them in Podnest.",
            ));
        }
        if !ALLOWED.contains(&name.as_str()) {
            return Err(wrong(&format!("\"{name}\" cannot be set here.")));
        }
    }
    let names = file.keys().cloned().collect();
    let mut all = json!(settings);
    if file.contains_key("start_command") {
        // Only one of them can count.
        all["start_arguments"] = Value::Null;
    }
    for (name, value) in file {
        all[name] = value;
    }
    let new = AppSettings::read(&all).map_err(|error| wrong(&error.public_message()))?;

    // The limits of a team count the saved settings.
    if new.memory_mb > settings.memory_mb {
        return Err(wrong(&format!(
            "memory_mb is {}, but the app may use {} MB. Raise it in Podnest first.",
            new.memory_mb, settings.memory_mb
        )));
    }
    if let (Some(new), Some(saved)) = (new.cpu_milli, settings.cpu_milli)
        && new > saved
    {
        return Err(wrong(&format!(
            "cpu_milli is {new}, but the app may use {saved}. Raise it in Podnest first."
        )));
    }
    *settings = new;
    Ok(names)
}

/// The names of the env vars in the example file next to it. It is only a hint for people, so a file
/// that cannot be read is no reason to stop.
pub fn expected(code: &Path, root_dir: &str) -> Expected {
    for file in FILES {
        let Ok(Some(path)) = inside(code, root_dir, file) else { continue };
        let Ok(open) = std::fs::File::open(path) else { continue };
        let mut text = Vec::new();
        if open.take(LARGEST).read_to_end(&mut text).is_ok() {
            let names = names_in(&String::from_utf8_lossy(&text));
            return Expected { file: Some(file.to_owned()), names };
        }
    }
    Expected::default()
}

fn read(code: &Path, root_dir: &str) -> Result<Option<String>> {
    let Some(path) = inside(code, root_dir, FILE)? else { return Ok(None) };
    let mut text = Vec::new();
    std::fs::File::open(path)?.take(LARGEST + 1).read_to_end(&mut text)?;
    if text.len() as u64 > LARGEST {
        return Err(wrong("it is larger than 64 KB."));
    }
    String::from_utf8(text).map(Some).map_err(|_| wrong("it is not text in UTF-8."))
}

/// Where a file of the repository is, if it is there and really in the repository.
fn inside(code: &Path, root_dir: &str, file: &str) -> Result<Option<PathBuf>> {
    let code = code.canonicalize()?;
    // The builder explains what is wrong with a root folder that does not exist.
    let path = code.join(root_dir.trim_start_matches('/')).join(file);
    if path.symlink_metadata().is_err() {
        return Ok(None);
    }
    // A link could lead to Podnest's own files.
    let path = path.canonicalize().map_err(|_| wrong("it is a link that leads nowhere."))?;
    if !path.starts_with(&code) {
        return Err(wrong("it is outside the repository."));
    }
    if !path.is_file() {
        return Err(wrong("it is not a file."));
    }
    Ok(Some(path))
}

fn wrong(why: &str) -> Error {
    Error::invalid(FILE, format!("{FILE}: {why}"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use podnest_actions::areas::services::BuildMethod;

    use super::*;

    fn with(text: &str, saved: AppSettings) -> Result<(AppSettings, Vec<String>)> {
        let code = tempfile::tempdir().unwrap();
        fs::write(code.path().join(FILE), text).unwrap();
        let mut settings = saved;
        apply(code.path(), "", &mut settings).map(|names| (settings, names))
    }

    fn refused(text: &str) -> String {
        with(text, AppSettings::default()).expect_err(text).public_message()
    }

    #[test]
    fn the_file_goes_before_the_saved_settings() {
        let saved = AppSettings {
            port: Some(3000),
            health_path: "/old".into(),
            cpu_milli: Some(1000),
            ..AppSettings::default()
        };
        let text = "health_path = \"/health\"\nmemory_mb = 256\ncpu_milli = 500\n\
                    before_live_command = \"npm run migrate\"\n\
                    [build]\nmethod = \"dockerfile\"\npath = \"Dockerfile.web\"\n";
        let (new, mut names) = with(text, saved.clone()).unwrap();
        let expected = AppSettings {
            health_path: "/health".into(),
            memory_mb: 256,
            cpu_milli: Some(500),
            before_live_command: Some("npm run migrate".into()),
            build: BuildMethod::Dockerfile { path: "Dockerfile.web".into(), stage: None },
            ..saved
        };
        assert_eq!(new, expected);
        names.sort();
        let all = ["before_live_command", "build", "cpu_milli", "health_path", "memory_mb"];
        assert_eq!(names, all);
        // Again, as after a crash of engine.
        assert_eq!(with(text, new.clone()).unwrap().0, new);
        assert_eq!(with("", new.clone()).unwrap(), (new, vec![]));
    }

    #[test]
    fn it_lies_in_the_root_folder_of_the_app() {
        let code = tempfile::tempdir().unwrap();
        fs::create_dir_all(code.path().join("apps/web")).unwrap();
        fs::write(code.path().join(FILE), "port = 1").unwrap();
        fs::write(code.path().join("apps/web").join(FILE), "port = 2").unwrap();
        for (root, port) in
            [("", Some(1)), ("/apps/web", Some(2)), ("apps", None), ("missing", None)]
        {
            let mut settings = AppSettings::default();
            apply(code.path(), root, &mut settings).unwrap();
            assert_eq!(settings.port, port, "{root}");
        }
    }

    #[test]
    fn it_cannot_raise_the_limits() {
        assert!(refused("memory_mb = 513").contains("may use 512 MB"));
        let small = AppSettings { cpu_milli: Some(500), ..AppSettings::default() };
        let error = with("cpu_milli = 501", small).unwrap_err().public_message();
        assert!(error.contains("may use 500"), "{error}");
        // No limit is saved, so this one is lower.
        assert_eq!(with("cpu_milli = 501", AppSettings::default()).unwrap().0.cpu_milli, Some(501));
    }

    #[test]
    fn it_says_what_is_wrong() {
        for (text, words) in [
            ("port = 80\nport = = 3", "line 2"),
            ("port = \"many\"", "port"),
            ("port = 0", "port"),
            ("[build]\nmethod = \"static\"\ndir = \"../..\"", "inside the repo"),
            ("[env]\nKEY = \"hunter2\"", "env vars cannot be set here"),
            ("patch = \"x\"", "\"patch\" cannot be set here"),
            ("login_gate = false", "\"login_gate\" cannot be set here"),
            ("server_folders = [\"/\"]", "\"server_folders\" cannot be set here"),
            ("base_images = []", "\"base_images\" cannot be set here"),
            ("submodules = []", "\"submodules\" cannot be set here"),
            ("host_network = true", "\"host_network\" cannot be set here"),
            ("network_mode = \"host\"", "\"network_mode\" cannot be set here"),
            ("[docker]\nnetwork_mode = \"host\"", "\"docker\" cannot be set here"),
        ] {
            let error = refused(text);
            assert!(error.starts_with(FILE) && error.contains(words), "{text}: {error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
        let long = format!("# {}", "x".repeat(LARGEST as usize));
        assert!(refused(&long).contains("64 KB"));
        // Not a crash of engine.
        refused(&format!("port = {}", "[".repeat(60_000)));
        refused(&format!("{}port = 1", "a.".repeat(30_000)));
    }

    #[test]
    fn the_example_file_gives_only_names() {
        let code = tempfile::tempdir().unwrap();
        let web = code.path().join("apps/web");
        fs::create_dir_all(&web).unwrap();
        assert_eq!(expected(code.path(), ""), Expected::default());
        fs::write(code.path().join(".env.sample"), "B=hunter2").unwrap();
        fs::write(web.join(".env.sample"), "C=").unwrap();
        fs::write(web.join(".env.example"), b"A=\xff\nA=").unwrap();
        let found = |root| {
            let Expected { file, names } = expected(code.path(), root);
            (file.unwrap_or_default(), names.join(" "))
        };
        assert_eq!(found(""), (".env.sample".to_owned(), "B".to_owned()));
        assert_eq!(found("/apps/web"), (".env.example".to_owned(), "A".to_owned()));
        assert_eq!(expected(code.path(), "missing"), Expected::default());
        // A file outside, a link that leads nowhere and a folder say nothing and stop nothing.
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "SECRET=1").unwrap();
        let link = code.path().join(".env.example");
        std::os::unix::fs::symlink(outside.path().join("secret"), &link).unwrap();
        assert_eq!(found(""), (".env.sample".to_owned(), "B".to_owned()));
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
        assert_eq!(found(""), (".env.sample".to_owned(), "B".to_owned()));
    }

    #[test]
    fn a_link_cannot_read_other_files() {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.key"), "port = 9").unwrap();
        let code = tempfile::tempdir().unwrap();
        let link = code.path().join(FILE);
        std::os::unix::fs::symlink(outside.path().join("secret.key"), &link).unwrap();
        std::os::unix::fs::symlink(outside.path(), code.path().join("folder")).unwrap();
        fs::write(outside.path().join(FILE), "port = 9").unwrap();
        for root in ["", "folder", "../"] {
            let mut settings = AppSettings::default();
            let error = apply(code.path(), root, &mut settings);
            assert!(error.is_err() || root == "../", "{root}");
            assert_eq!(settings.port, None, "{root}");
        }
    }
}
