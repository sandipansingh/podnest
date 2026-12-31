//! Paths that a Compose file mounts from the project's folder, but that are not there.
//!
//! Like with Docker, each becomes an empty folder. Often that is wanted, such as for `./data`. For a
//! file it is a mistake, and the program that reads it only says something like "is a directory".

use podnest_actions::areas::compose::{From, Project};
use podnest_core::Error;

use super::{files::content, version::Version};

/// Endings of files that programs read. A folder can have a dot too, such as `conf.d`.
const ENDINGS: [&str; 41] = [
    "acl",
    "cert",
    "cfg",
    "cnf",
    "conf",
    "config",
    "cron",
    "crt",
    "css",
    "csv",
    "env",
    "hcl",
    "htm",
    "html",
    "htpasswd",
    "ini",
    "jinja",
    "js",
    "json",
    "key",
    "list",
    "lua",
    "mjs",
    "pem",
    "php",
    "properties",
    "pub",
    "py",
    "rb",
    "rules",
    "sh",
    "sql",
    "template",
    "tmpl",
    "toml",
    "ts",
    "txt",
    "vcl",
    "xml",
    "yaml",
    "yml",
];

#[derive(Debug, PartialEq)]
pub(super) struct Missing<'a> {
    path: &'a str,
    /// The services that mount it.
    services: Vec<&'a str>,
    is_file: bool,
}

/// `has` says whether the project has a file or folder at a path.
pub(super) fn missing(project: &Project, has: impl Fn(&str) -> bool) -> Vec<Missing<'_>> {
    let mut all: Vec<Missing> = Vec::new();
    for (name, service) in &project.services {
        for mount in &service.mounts {
            let From::Project(path) = &mount.from else { continue };
            if has(path) {
                continue;
            }
            // Either name can show it: `./web:/etc/nginx/nginx.conf`.
            let is_file = is_file(path) || is_file(&mount.target);
            match all.iter_mut().find(|other| other.path == path) {
                Some(other) => {
                    if !other.services.contains(&&**name) {
                        other.services.push(name);
                    }
                    other.is_file |= is_file;
                }
                None => all.push(Missing { path, services: vec![name], is_file }),
            }
        }
    }
    all
}

fn is_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase());
    ending.is_some_and(|ending| ENDINGS.contains(&&*ending))
        || ["Caddyfile", "Corefile", "Dockerfile", "Procfile"].contains(&name)
}

impl Missing<'_> {
    /// For the build log. The volume of an earlier version can still have something there.
    pub fn line(&self, from_git: bool) -> String {
        let Self { path, services, is_file } = self;
        let place = if from_git { "in the repository" } else { "among the files of the project" };
        let who = services.join(" and ");
        let get = if services.len() > 1 { "get" } else { "gets" };
        let end = "unless an earlier version left something there.";
        if !is_file {
            return format!("\"./{path}\" is not {place}, so {who} {get} an empty folder, {end}");
        }
        let advice = if from_git {
            "Check the path in the Compose file, and whether .gitignore leaves the file out."
        } else {
            "Add the file, or check the path in the Compose file."
        };
        format!(
            "Warning: the file \"./{path}\" is not {place}, so {who} {get} an empty folder in its \
             place, {end} {advice}"
        )
    }
}

/// Puts missing files in front of the reason why a service did not start, because they are the
/// likely cause.
pub(super) fn explain(version: &Version, error: Error) -> Error {
    let Error::Conflict { message } = &error else { return error };
    let has = |path: &str| content(&version.files, path).next().is_some();
    let all = missing(&version.project, has);
    // Every reason starts with the name of its service.
    let about = |name: &&str| {
        message
            .strip_prefix(*name)
            .is_some_and(|rest| rest.starts_with(':') || rest.starts_with(' '))
    };
    let of_it = all.iter().filter(|missing| missing.is_file && missing.services.iter().any(about));
    let paths: Vec<_> = of_it.map(|missing| format!("\"./{}\"", missing.path)).collect();
    if paths.is_empty() {
        return error;
    }
    let (paths, are) = (paths.join(" and "), if paths.len() > 1 { "are" } else { "is" });
    Error::conflict(format!(
        "{paths} {are} missing in the project, so there may be an empty folder instead of the file. \
         {message}"
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use podnest_actions::areas::compose::{Content, StackSettings};

    use super::*;

    const FILE: &str = r#"
services:
  api:
    image: a
    volumes: [ "./shared.yml:/a", "./there.conf:/b", "./full:/c", "named:/d" ]
  web:
    image: a
    volumes: [ "./nginx.conf:/etc/nginx/nginx.conf", "./data:/data", "./conf.d:/e", "./shared.yml:/f" ]
volumes: { named: {} }
"#;

    fn version(file: &str) -> Version {
        let mut content = Content { compose: file.into(), ..Default::default() };
        for path in ["there.conf", "full/a"] {
            content.files.insert(path.into(), "x".into());
        }
        Version::read("dep_1", StackSettings::default(), &content, BTreeMap::new()).unwrap()
    }

    fn lines(from_git: bool) -> Vec<String> {
        let version = version(FILE);
        let has = |path: &str| content(&version.files, path).next().is_some();
        missing(&version.project, has).iter().map(|missing| missing.line(from_git)).collect()
    }

    #[test]
    fn each_missing_path_is_named_once_with_its_services() {
        let lines = lines(true);
        assert_eq!(lines.len(), 4, "{lines:?}");
        let starts = [
            "Warning: the file \"./shared.yml\" is not in the repository, so api and web get an",
            "Warning: the file \"./nginx.conf\" is not in the repository, so web gets an",
            "\"./data\" is not in the repository, so web gets an empty folder, unless",
            "\"./conf.d\" is not in the repository, so web gets an empty folder, unless",
        ];
        for (line, start) in lines.iter().zip(starts) {
            assert!(line.starts_with(start), "{line}");
        }
        assert!(lines[1].contains(".gitignore") && !lines[2].contains(".gitignore"));
    }

    #[test]
    fn a_pasted_project_has_no_repository() {
        for line in lines(false) {
            assert!(line.contains("is not among the files of the project"), "{line}");
            assert!(!line.contains(".gitignore"), "{line}");
        }
    }

    #[test]
    fn the_reason_names_the_missing_files_of_the_service_that_failed() {
        let version = version(FILE);
        let told = |message: &str| explain(&version, Error::conflict(message)).public_message();
        let web = told("web: The app stopped right after it started.");
        assert!(web.starts_with("\"./shared.yml\" and \"./nginx.conf\" are missing"), "{web}");
        assert!(web.ends_with(" web: The app stopped right after it started."), "{web}");
        let api = told("api was not healthy within 5 seconds.");
        assert!(api.starts_with("\"./shared.yml\" is missing"), "{api}");
        for other in ["webshop: The app stopped.", "It moved to another server meanwhile."] {
            assert_eq!(told(other), other);
        }
    }
}
