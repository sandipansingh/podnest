//! The app's source code: getting it from Git, and reading it without leaving its folder.

use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, anyhow};
use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_core::{Error, OrInternal, Result, Secret};
use tokio::process::Command;
use url::Url;

/// A clone that takes longer than this hangs.
const LONGEST_FETCH: Duration = Duration::from_secs(15 * 60);

/// Gets the files of one commit, without its history. `into` is an empty folder.
///
/// `url` is `https://`, `http://`, `git://`, `ssh://` or `user@host:path`, and may hold a token.
/// `commit` is the full hash. Neither the token nor the address appears in an error.
pub async fn fetch(url: &Secret, commit: &str, into: &Path) -> Result<()> {
    if !matches!(commit.len(), 40 | 64) || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::invalid("commit", "The commit must be a full commit hash."));
    }
    let remote = Remote::parse(url)?;
    // A file instead of arguments, because every program on the server can read those. It is a
    // global setting, so submodules on the same host use the token as well.
    let mut config = tempfile::NamedTempFile::new()?;
    config.write_all(remote.config.expose().as_bytes())?;
    let git = Git { config: config.path(), folder: into, remote: &remote };

    let steps = async {
        git.run(&["init", "-q"]).await?;
        git.run(&["remote", "add", "origin", &remote.address]).await?;
        git.run(&["fetch", "-q", "--depth=1", "--no-tags", "origin", commit])
            .await
            .map_err(|failure| failure.explain(commit))?;
        git.run(&["checkout", "-q", "--detach", "FETCH_HEAD"]).await?;
        if into.join(".gitmodules").exists() {
            git.run(&["submodule", "update", "-q", "--init", "--recursive", "--depth=1"]).await?;
        }
        Ok::<_, Error>(())
    };
    tokio::time::timeout(LONGEST_FETCH, steps)
        .await
        .map_err(|_| Error::invalid("source", "Getting the source code took over 15 minutes."))??;
    // Builds do not need it, and it would end up in many images.
    tokio::fs::remove_dir_all(into.join(".git")).await?;
    Ok(())
}

/// A Git address split into what may be seen and what may not.
struct Remote {
    address: String,
    config: Secret,
    hidden: Vec<String>,
}

impl Remote {
    fn parse(url: &Secret) -> Result<Self> {
        let wrong = || Error::invalid("source", "This is not a Git address Podnest can use.");
        let text = url.expose();
        let Ok(mut parsed) = Url::parse(text) else {
            // user@host:path
            let (host, path) = text.split_once(':').ok_or_else(wrong)?;
            let plain = |c: char| c.is_ascii_alphanumeric() || "@._-".contains(c);
            let host_ok = !host.starts_with('-') && host.contains('@') && host.chars().all(plain);
            // `ext::command` would run the command.
            if !host_ok || path.starts_with(':') || path.is_empty() {
                return Err(wrong());
            }
            return Ok(Self { address: text.into(), config: Secret::default(), hidden: vec![] });
        };
        if !matches!(parsed.scheme(), "https" | "http" | "git" | "ssh") || !parsed.has_host() {
            return Err(wrong());
        }
        let mut remote =
            Self { address: String::new(), config: Secret::default(), hidden: vec![text.into()] };
        let has_login = !parsed.username().is_empty() || parsed.password().is_some();
        if matches!(parsed.scheme(), "https" | "http") && has_login {
            let decode = |text: &str| -> Vec<u8> {
                url::form_urlencoded::parse(text.replace('+', "%2B").as_bytes())
                    .next()
                    .map(|(name, _)| name.into_owned().into_bytes())
                    .unwrap_or_default()
            };
            let (user, password) = (parsed.username(), parsed.password().unwrap_or_default());
            let login = [&decode(user)[..], b":", &decode(password)].concat();
            let header = BASE64_STANDARD.encode(&login);
            for secret in [
                password.to_owned(),
                String::from_utf8_lossy(&decode(password)).into_owned(),
                // A token may also be given as the user name, with no password.
                if password.is_empty() { user.to_owned() } else { String::new() },
                header.clone(),
            ] {
                remote.hidden.push(secret);
            }
            parsed.set_username("").map_err(|_| wrong())?;
            parsed.set_password(None).map_err(|_| wrong())?;
            // Only for this host, so that a submodule elsewhere never gets it.
            remote.config = Secret::from(format!(
                "[http \"{}/\"]\n\textraHeader = Authorization: Basic {header}\n",
                parsed.origin().ascii_serialization()
            ));
        } else if let Some(password) = parsed.password() {
            remote.hidden.push(password.to_owned());
        }
        remote.address = parsed.to_string();
        remote.hidden.push(remote.address.clone());
        remote.hidden.retain(|secret| !secret.is_empty());
        Ok(remote)
    }
}

struct Git<'a> {
    config: &'a Path,
    folder: &'a Path,
    remote: &'a Remote,
}

impl Git<'_> {
    async fn run(&self, args: &[&str]) -> Result<(), GitFailure> {
        let mut command = Command::new("git");
        command.env_clear();
        for (name, value) in std::env::vars_os() {
            // Nothing else of Podnest's own settings is Git's business.
            let name_text = name.to_string_lossy().to_lowercase();
            let keep = ["path", "home", "ssl_cert_file", "ssl_cert_dir", "git_ssl_cainfo"];
            if keep.contains(&name_text.as_str()) || name_text.ends_with("_proxy") {
                command.env(name, value);
            }
        }
        let out = command
            .args(args)
            .current_dir(self.folder)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.config)
            .env("GIT_ALLOW_PROTOCOL", "https:http:git:ssh")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| GitFailure(format!("git did not start: {error}")))?;
        if out.status.success() {
            return Ok(());
        }
        let mut text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        for secret in &self.remote.hidden {
            text = text.replace(secret, "***");
        }
        Err(GitFailure(text))
    }
}

/// What Git said, with nothing secret in it.
struct GitFailure(String);

impl GitFailure {
    fn explain(self, commit: &str) -> Error {
        let short = &commit[..7];
        let text = self.0.to_lowercase();
        let any = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
        if any(&["not our ref", "couldn't find remote ref", "no such remote ref", "unadvertised"]) {
            return Error::invalid(
                "commit",
                format!("The commit {short} is not in the repository any more."),
            );
        }
        let no_access = [
            "authentication failed",
            "could not read username",
            "could not read password",
            "permission denied",
            "not found",
            "error: 403",
        ];
        if any(&no_access) {
            return Error::invalid(
                "source",
                "The repository does not exist, or Podnest has no access to it.",
            );
        }
        self.into()
    }
}

impl From<GitFailure> for Error {
    fn from(GitFailure(text): GitFailure) -> Self {
        let last = text.lines().last().unwrap_or("Git gave no reason").to_owned();
        Error::invalid("source", format!("Could not get the source code: {last}"))
    }
}

/// The folder `path` inside `root`. A link that leads out of `root` is refused, because it would
/// let a repository read the server's own files.
pub fn folder(root: &Path, path: &str) -> Result<PathBuf> {
    let found = inside(root, path)?;
    if !found.is_dir() {
        return Err(Error::invalid("source", format!("\"{path}\" is not a folder.")));
    }
    Ok(found)
}

pub fn file(root: &Path, path: &str) -> Result<PathBuf> {
    let found = inside(root, path)?;
    if !found.is_file() {
        return Err(Error::invalid("source", format!("\"{path}\" is not a file.")));
    }
    Ok(found)
}

fn inside(root: &Path, path: &str) -> Result<PathBuf> {
    let outside = || Error::invalid("source", format!("\"{path}\" is outside the repository."));
    let relative = Path::new(path.trim_start_matches('/'));
    if relative.components().any(|part| part == Component::ParentDir) {
        return Err(outside());
    }
    let root = root.canonicalize().context("the source folder").map_err(Error::Internal)?;
    let found = root.join(relative).canonicalize().map_err(|_| {
        Error::invalid("source", format!("There is no \"{path}\" in the repository."))
    })?;
    if !found.starts_with(&root) {
        return Err(outside());
    }
    Ok(found)
}

/// Writes a folder and some extra files as one tar archive, below `prefix`. Links stay links, so
/// they are followed only where the archive is unpacked.
pub fn pack(
    to: impl Write,
    prefix: &str,
    context: &Path,
    extra: &[(&str, Vec<u8>)],
) -> std::io::Result<()> {
    let mut tar = tar::Builder::new(to);
    tar.follow_symlinks(false);
    // The same owner and time for every file, so that BuildKit finds its cache again.
    tar.mode(tar::HeaderMode::Deterministic);
    tar.append_dir_all(format!("{prefix}/app"), context)?;
    let mut folder = tar::Header::new_gnu();
    folder.set_entry_type(tar::EntryType::Directory);
    folder.set_mode(0o755);
    folder.set_size(0);
    tar.append_data(&mut folder, format!("{prefix}/extra/"), std::io::empty())?;
    for (name, bytes) in extra {
        let mut file = tar::Header::new_gnu();
        file.set_mode(0o644);
        file.set_size(bytes.len() as u64);
        tar.append_data(&mut file, format!("{prefix}/extra/{name}"), &bytes[..])?;
    }
    tar.into_inner()?.flush()
}

/// The first file in a tar archive.
pub fn unpack_one(tar: &[u8]) -> Result<Vec<u8>> {
    let mut archive = tar::Archive::new(tar);
    let mut file = archive
        .entries()
        .internal()?
        .next()
        .ok_or_else(|| Error::Internal(anyhow!("the archive is empty")))?
        .internal()?;
    let mut bytes = vec![];
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Remote {
        Remote::parse(&url.into()).unwrap()
    }

    #[test]
    fn the_token_is_taken_out_of_the_address() {
        let remote = parse("https://x-access-token:p%40ss+1@github.com/a/b.git");
        assert_eq!(remote.address, "https://github.com/a/b.git");
        let header = BASE64_STANDARD.encode("x-access-token:p@ss+1");
        assert_eq!(
            remote.config.expose(),
            format!(
                "[http \"https://github.com/\"]\n\textraHeader = Authorization: Basic {header}\n"
            )
        );
        for secret in ["p%40ss+1", "p@ss+1", header.as_str()] {
            assert!(remote.hidden.iter().any(|hidden| hidden == secret), "{secret}");
        }
    }

    #[test]
    fn a_token_can_be_the_user_name() {
        let remote = parse("https://ghp_1@github.com/a/b.git");
        assert!(remote.hidden.iter().any(|hidden| hidden == "ghp_1"));
        assert!(remote.config.expose().contains(&BASE64_STANDARD.encode("ghp_1:")));
    }

    #[test]
    fn an_address_without_a_token_stays_as_it_is() {
        for address in ["https://example.com/a.git", "git@github.com:a/b.git", "ssh://git@h/a.git"]
        {
            let remote = parse(address);
            assert_eq!(remote.address, address);
            assert_eq!(remote.config.expose(), "");
        }
    }

    #[test]
    fn packed_links_stay_links() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("link")).unwrap();
        let mut bytes = vec![];
        pack(&mut bytes, "work/1", dir.path(), &[("Dockerfile", b"FROM x".to_vec())]).unwrap();
        let mut archive = tar::Archive::new(&bytes[..]);
        let entries: Vec<(String, tar::EntryType)> = archive
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|e| (e.path().unwrap().display().to_string(), e.header().entry_type()))
            .collect();
        assert!(entries.contains(&("work/1/app/link".into(), tar::EntryType::Symlink)));
        assert!(entries.contains(&("work/1/extra/Dockerfile".into(), tar::EntryType::Regular)));
    }
}
