//! Paths that a Compose file mounts from the project's folder, but that are not there.
//!
//! Like with Docker, each becomes an empty folder. Often that is wanted, such as for `./data`. For a
//! file it is a mistake, and the program that reads it only says something like "is a directory".

use std::collections::HashMap;

use podnest_actions::areas::compose::{From, Project, shown_path};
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

/// A Compose file can have any number of mounts.
const MOST_LINES: usize = 20;
/// Names in one sentence.
const MOST_NAMES: usize = 5;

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
    let mut known: HashMap<&str, usize> = HashMap::new();
    for (name, service) in &project.services {
        for mount in &service.mounts {
            let From::Project(path) = &mount.from else { continue };
            if has(path) {
                continue;
            }
            // Either name can show it: `./web:/etc/nginx/nginx.conf`.
            let is_file = is_file(path) || is_file(&mount.target);
            let at = *known.entry(path).or_insert_with(|| {
                all.push(Missing { path, services: Vec::new(), is_file: false });
                all.len() - 1
            });
            let found = &mut all[at];
            // The mounts of a service come one after the other.
            if found.services.last() != Some(&&**name) {
                found.services.push(name);
            }
            found.is_file |= is_file;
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
    fn line(&self, from_git: bool) -> String {
        let Self { services, is_file, .. } = self;
        let path = shown_path(self.path);
        let place = if from_git { "in the repository" } else { "among the files of the project" };
        let who = list(services);
        let get = if services.len() > 1 { "get" } else { "gets" };
        let end = "unless an earlier version left something there.";
        if !is_file {
            return format!("\"{path}\" is not {place}, so {who} {get} an empty folder, {end}");
        }
        let advice = if from_git {
            "Check the path in the Compose file, and whether .gitignore leaves the file out."
        } else {
            "Add the file, or check the path in the Compose file."
        };
        format!(
            "Warning: the file \"{path}\" is not {place}, so {who} {get} an empty folder in its \
             place, {end} {advice}"
        )
    }
}

/// For the build log. Files come first, because they are mistakes.
pub(super) fn lines(all: &[Missing], from_git: bool) -> Vec<String> {
    let (files, folders): (Vec<_>, Vec<_>) = all.iter().partition(|missing| missing.is_file);
    let sorted = files.into_iter().chain(folders);
    let mut lines: Vec<_> = sorted.take(MOST_LINES).map(|missing| missing.line(from_git)).collect();
    match all.len().saturating_sub(MOST_LINES) {
        0 => {}
        1 => lines.push("1 more path is missing too.".into()),
        more => lines.push(format!("{more} more paths are missing too.")),
    }
    lines
}

/// "a, b and c", or "a, b, c, d, e and 7 more".
fn list<T: AsRef<str>>(names: &[T]) -> String {
    let (first, end) = match names {
        [] => return String::new(),
        [one] => return one.as_ref().to_owned(),
        [first @ .., last] if names.len() <= MOST_NAMES => (first, last.as_ref().to_owned()),
        _ => (&names[..MOST_NAMES], format!("{} more", names.len() - MOST_NAMES)),
    };
    let first: Vec<_> = first.iter().map(AsRef::as_ref).collect();
    format!("{} and {end}", first.join(", "))
}

/// How `explain` ends before the reason.
const INSTEAD: &str =
    " missing in the project, so there may be an empty folder instead of the file. ";

/// What `explain` put in front of a reason, and the reason.
pub(crate) fn split(reason: &str) -> (&str, &str) {
    let end = reason.find(INSTEAD).filter(|_| reason.starts_with("\"."));
    reason.split_at(end.map_or(0, |at| at + INSTEAD.len()))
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
    let paths: Vec<_> = of_it.map(|missing| format!("\"{}\"", shown_path(missing.path))).collect();
    if paths.is_empty() {
        return error;
    }
    let (paths, are) = (list(&paths), if paths.len() > 1 { "are" } else { "is" });
    Error::conflict(format!("{paths} {are}{INSTEAD}{message}"))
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
        super::lines(&missing(&version.project, has), from_git)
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

    #[test]
    fn a_long_list_ends_with_how_many_more_there_are() {
        let mut file = "services:\n  web:\n    image: a\n    volumes:\n".to_owned();
        file += &(0..30).map(|n| format!("      - ./folder{n}:/m/f{n}\n")).collect::<String>();
        file += &(0..3).map(|n| format!("      - ./{n}.conf:/m/{n}\n")).collect::<String>();
        let has = |_: &str| false;
        let version = version(&file);
        let lines = super::lines(&missing(&version.project, has), true);
        assert_eq!(lines.len(), 21, "{lines:?}");
        // Files come first, because they are mistakes.
        assert!(lines[..3].iter().all(|line| line.starts_with("Warning: the file")), "{lines:?}");
        assert_eq!(lines[20], "13 more paths are missing too.");

        let mut file = "services:\n".to_owned();
        for n in 10..40 {
            file += &format!(
                "  s{n}:\n    image: a\n    volumes: [ \"./a.conf:/a\", \"./{n}.conf:/b\" ]\n"
            );
        }
        file += "  web:\n    image: a\n    volumes:\n";
        file += &(0..30).map(|n| format!("      - ./{n}.yml:/m/{n}\n")).collect::<String>();
        let version = self::version(&file);
        let lines = super::lines(&missing(&version.project, has), true);
        assert!(lines[0].contains("so s10, s11, s12, s13, s14 and 25 more get an"), "{}", lines[0]);
        let error = explain(&version, Error::conflict("web: It stopped.")).public_message();
        let start =
            "\"./0.yml\", \"./1.yml\", \"./2.yml\", \"./3.yml\", \"./4.yml\" and 25 more are";
        assert!(error.starts_with(start), "{error}");
    }
}
