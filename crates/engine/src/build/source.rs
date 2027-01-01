//! The app's source code: getting it from Git, and reading it without leaving its folder.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{Read, Seek, Write},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};

use anyhow::{Context, anyhow};
use base64::{Engine, prelude::BASE64_STANDARD};
use podnest_actions::areas::git::SKIP;
use podnest_core::{Error, OrInternal, Result, Secret};
use podnest_integrations::network::{Reach, Unreachable};
use rustix::process::{Pid, Signal, kill_process_group};
use sha2::{Digest, Sha256};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};
use url::Url;

use super::{
    gate::{self, Gate},
    lfs::{Pointer, Store, Total, names},
    ssh::{self, Ssh, SshKey},
};

/// A clone that takes longer than this hangs.
const LONGEST_FETCH: Duration = Duration::from_secs(15 * 60);
/// How long to wait before getting a commit again, after the network failed.
const AGAIN: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(6)];
const LONGEST_LIST: Duration = Duration::from_secs(60);
/// So that code which asks for more and more submodules ends.
const MOST_SUBMODULES: usize = 200;
const DEEPEST_SUBMODULE: usize = 10;

/// The dates of packed files are between 1990 and 2024: some programs refuse older or future ones.
const OLDEST: u64 = 631_152_000;
const YEARS: u64 = 34 * 365 * 24 * 60 * 60;

/// One commit in a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    /// The first line of its message. Only known after `fetch`.
    pub message: String,
    /// Or its tag. Only known after `newest` and `tags`.
    pub branch: String,
    /// What people should read in the deploy's log. Only known after `fetch`.
    pub notes: Vec<String>,
    /// Whether some of its files are kept in Git LFS. Only known after `fetch`.
    pub in_lfs: bool,
}

/// Where a repository is, with what opens it.
#[derive(Clone, Debug)]
pub struct Repository {
    /// May hold a token.
    pub url: Secret,
    /// Only for an address that uses SSH.
    pub key: Option<SshKey>,
}

impl From<Secret> for Repository {
    fn from(url: Secret) -> Self {
        Self { url, key: None }
    }
}

/// The same, borrowed. An address alone is enough for what needs no key.
#[derive(Clone, Copy)]
pub struct At<'a> {
    url: &'a Secret,
    key: Option<&'a SshKey>,
}

impl<'a> From<&'a Secret> for At<'a> {
    fn from(url: &'a Secret) -> Self {
        Self { url, key: None }
    }
}

impl<'a> From<&'a Repository> for At<'a> {
    fn from(Repository { url, key }: &'a Repository) -> Self {
        Self { url, key: key.as_ref() }
    }
}

/// The newest commit of a branch, or of the repository's main branch.
///
/// `reach` says what the team that gave the address may connect to.
pub async fn newest<'a>(
    url: impl Into<At<'a>>,
    branch: Option<&str>,
    reach: Reach,
) -> Result<Commit> {
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let wanted = match branch {
        None => "HEAD".to_owned(),
        // The commits of a pull request from a fork are not on a branch. See `areas::previews`.
        Some(whole) if whole.starts_with("refs/") => whole.to_owned(),
        Some(branch) => format!("refs/heads/{branch}"),
    };
    let args = ["ls-remote", "--symref", "--", &remote.address, &wanted];
    let (listed, whole) = git.list(&args).await?;
    let mut found = Commit { branch: branch.unwrap_or_default().to_owned(), ..Default::default() };
    for line in listed.lines() {
        match line.split_once('\t') {
            Some((id, name)) if name == wanted => match id.strip_prefix("ref: refs/heads/") {
                Some(main) => found.branch = main.to_owned(),
                None => found.id = id.to_owned(),
            },
            _ => {}
        }
    }
    if !found.id.is_empty() {
        return Ok(found);
    }
    if !whole {
        return Err(too_long("branches"));
    }
    Err(Error::invalid(
        "branch",
        match branch {
            Some(branch) => format!("The repository has no branch \"{branch}\"."),
            None => "The repository has no commit yet.".to_owned(),
        },
    ))
}

/// The branches of a repository, as its host lists them.
pub struct Heads {
    /// The main one. An old Git server may not say it.
    pub main: Option<String>,
    pub branches: Vec<Commit>,
    /// Whether these are all of them.
    pub whole: bool,
}

/// About 40,000 branches or tags.
const MOST_LISTED: usize = 4 << 20;

fn too_long(what: &str) -> Error {
    Error::invalid("source", format!("The repository has too many {what} for Podnest."))
}

/// Every branch with its newest commit.
pub async fn heads<'a>(url: impl Into<At<'a>>, reach: Reach) -> Result<Heads> {
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let args = ["ls-remote", "--symref", "--", &remote.address, "HEAD", "refs/heads/*"];
    let (listed, whole) = git.list(&args).await?;
    let mut heads = Heads { main: None, branches: Vec::new(), whole };
    for line in listed.lines() {
        let Some((id, name)) = line.split_once('\t') else { continue };
        if let Some(branch) = id.strip_prefix("ref: refs/heads/").filter(|_| name == "HEAD") {
            heads.main = Some(branch.to_owned());
        } else if let Some(branch) = name.strip_prefix("refs/heads/") {
            let (id, branch) = (id.to_owned(), branch.to_owned());
            heads.branches.push(Commit { id, branch, ..Default::default() });
        }
    }
    Ok(heads)
}

/// The commits of all tags, the highest version first. `v2-rc1` comes after `v2`.
pub async fn tags<'a>(url: impl Into<At<'a>>, reach: Reach) -> Result<Vec<Commit>> {
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let args = ["-c", "versionsort.suffix=-", "ls-remote", "--tags", "--sort=-version:refname"];
    let args = [&args[..], &["--", &remote.address]].concat();
    let (listed, whole) = git.list(&args).await?;
    // The lines left out could be the commits inside the highest ones.
    if !whole {
        return Err(too_long("tags"));
    }
    let (mut tags, mut inner) = (Vec::new(), HashMap::new());
    for line in listed.lines() {
        let Some((id, name)) = line.split_once('\t') else { continue };
        let Some(name) = name.strip_prefix("refs/tags/") else { continue };
        // A tag with a message is an object of its own. This line names the commit inside.
        match name.strip_suffix("^{}") {
            Some(name) => drop(inner.insert(name, id)),
            None => tags.push((name, id)),
        }
    }
    let commit = |(name, id): (&str, &str)| Commit {
        id: inner.get(name).copied().unwrap_or(id).to_owned(),
        branch: name.to_owned(),
        ..Default::default()
    };
    Ok(tags.into_iter().map(commit).collect())
}

/// Whether a branch, or the repository's main branch, holds a commit.
///
/// Git servers such as GitHub also give out the commits of forks under the address of the original
/// repository, so a commit that can be fetched may come from a stranger.
pub async fn is_on<'a>(
    url: impl Into<At<'a>>,
    branch: Option<&str>,
    commit: &str,
    reach: Reach,
) -> Result<bool> {
    let url = url.into();
    let newest = newest(url, branch, reach).await?;
    Ok(newest.id == commit || history(url, &newest.id, reach).await?.contains(commit))
}

/// All commits of a branch, or of the repository's main branch.
pub async fn commits<'a>(
    url: impl Into<At<'a>>,
    branch: Option<&str>,
    reach: Reach,
) -> Result<HashSet<String>> {
    let url = url.into();
    history(url, &newest(url, branch, reach).await?.id, reach).await
}

/// This commit and all before it.
pub async fn history<'a>(
    url: impl Into<At<'a>>,
    newest: &str,
    reach: Reach,
) -> Result<HashSet<String>> {
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let steps = async {
        empty(&git, newest).await?;
        // Only the commits and no files, where the Git server can do that.
        let args = ["fetch", "-q", "--no-tags", "--filter=tree:0", "origin", newest];
        git.run(&args).await.map_err(|failure| failure.explain(None))?;
        let all = git.run(&["rev-list", "FETCH_HEAD"]).await?;
        Ok::<_, Error>(all.lines().map(str::to_owned).collect())
    };
    tokio::time::timeout(LONGEST_FETCH, steps).await.map_err(|_| {
        Error::invalid("source", "Reading the history of the branch took over 15 minutes.")
    })?
}

/// Whether the files of two commits differ in one of these places. They are written as in Git, and
/// a `!` in front leaves one out. A `/` in front changes nothing, because all start at the top.
pub async fn differ<'a>(
    url: impl Into<At<'a>>,
    old: &str,
    new: &str,
    places: &[String],
    reach: Reach,
) -> Result<bool> {
    let places: Vec<_> = places
        .iter()
        .map(|place| match place.strip_prefix('!') {
            Some(place) => format!(":(exclude,glob){}", place.trim_start_matches('/')),
            None => format!(":(glob){}", place.trim_start_matches('/')),
        })
        .collect();
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let steps = async {
        empty(&git, new).await?;
        // Only the lists of files, where the Git server can do that.
        let args = ["fetch", "-q", "--depth=1", "--no-tags", "--filter=blob:none", "origin"];
        let args = [&args[..], &[old, new]].concat();
        git.run(&args).await.map_err(|failure| failure.explain(None))?;
        let args = ["diff", "--name-only", "--no-renames", old, new, "--"];
        let args = args.into_iter().chain(places.iter().map(String::as_str)).collect::<Vec<_>>();
        Ok::<_, Error>(!git.run(&args).await?.is_empty())
    };
    tokio::time::timeout(LONGEST_FETCH, steps)
        .await
        .map_err(|_| Error::invalid("source", "Comparing two commits took over 15 minutes."))?
}

/// The newest commit that two others have in common, from where each went its own way.
pub async fn common<'a>(
    url: impl Into<At<'a>>,
    one: &str,
    other: &str,
    reach: Reach,
) -> Result<String> {
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let steps = async {
        empty(&git, one).await?;
        // Only the commits and no files, where the Git server can do that.
        let args = ["fetch", "-q", "--no-tags", "--filter=tree:0", "origin", one, other];
        git.run(&args).await.map_err(|failure| failure.explain(None))?;
        Ok::<_, Error>(git.run(&["merge-base", one, other]).await?)
    };
    tokio::time::timeout(LONGEST_FETCH, steps).await.map_err(|_| {
        Error::invalid("source", "Reading the history of the branch took over 15 minutes.")
    })?
}

/// Whether a commit says that it is not to be deployed.
pub async fn says_skip<'a>(url: impl Into<At<'a>>, commit: &str, reach: Reach) -> Result<bool> {
    says(url, commit, &SKIP, reach).await
}

/// Whether the message of a commit has one of these words, in any case.
///
/// Git looks for that itself, because whoever can push decides how long a message is.
pub async fn says<'a>(
    url: impl Into<At<'a>>,
    commit: &str,
    words: &[&str],
    reach: Reach,
) -> Result<bool> {
    let words: Vec<String> = words.iter().map(|word| format!("--grep={word}")).collect();
    let remote = Remote::at(url.into())?;
    let folder = tempfile::tempdir()?;
    let git = Git::new(&remote, folder.path(), reach).await?;
    let steps = async {
        empty(&git, commit).await?;
        // Without the files, where the Git server can do that.
        let args = ["fetch", "-q", "--depth=1", "--no-tags", "--filter=tree:0", "origin", commit];
        git.run(&args).await.map_err(|failure| failure.explain(None))?;
        let args = ["log", "--no-walk", "-i", "-F", "--format=%H"];
        let words = words.iter().map(String::as_str);
        let args: Vec<_> = args.into_iter().chain(words).chain(["FETCH_HEAD"]).collect();
        Ok::<_, Error>(!git.run(&args).await?.is_empty())
    };
    // It only looks at one commit, and holds up the deploy meanwhile.
    tokio::time::timeout(LONGEST_LIST, steps)
        .await
        .map_err(|_| Error::invalid("source", "Reading a commit took over a minute."))?
}

/// For `git init`. A repository can only get commits from one that names them in the same way.
fn format_of(commit: &str) -> &'static str {
    // An older Git knows only the short ones, and not this argument.
    if commit.len() == 64 { "--object-format=sha256" } else { "-q" }
}

/// An empty repository without files, which only knows where the other one is.
/// `commit` is one that it will get.
async fn empty(git: &Git<'_>, commit: &str) -> Result<(), GitFailure> {
    git.run(&["init", "-q", "--bare", format_of(commit)]).await?;
    git.run(&["remote", "add", "origin", &git.remote.address]).await.map(drop)
}

/// Gets the files of one commit, without its history. `into` is an empty folder.
///
/// Submodules are fetched like a stranger would: without the token, without the deploy key, and never from
/// a private network. Whoever can push to this repository, or open a pull request, chooses their
/// addresses, and could otherwise read everything else that Podnest can. Only `private`, the
/// addresses that a person allowed, are fetched with the sign-in that each of them holds.
///
/// `url` is `https://`, `http://`, `ssh://` or `user@host:path`, and may hold a token.
/// `commit` is the full hash. Neither the token nor the address appears in an error.
pub async fn fetch<'a>(
    url: impl Into<At<'a>>,
    commit: &str,
    into: &Path,
    reach: Reach,
    private: &[Secret],
) -> Result<Commit> {
    fetch_with(url, commit, into, reach, private, false).await
}

/// As [`fetch`]. With `keep_git`, the folder `.git` stays, with this one commit and nothing about how
/// Podnest got it.
pub async fn fetch_with<'a>(
    url: impl Into<At<'a>>,
    commit: &str,
    into: &Path,
    reach: Reach,
    private: &[Secret],
    keep_git: bool,
) -> Result<Commit> {
    if !matches!(commit.len(), 40 | 64) || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::invalid("commit", "The commit must be a full commit hash."));
    }
    let remote = Remote::at(url.into())?;
    let git = Git::new(&remote, into, reach).await?;

    let steps = async {
        let tries = get_commit(&git, commit).await?;
        let from_lfs = add_submodules(&remote, into, reach, private).await?;
        let message = git.run(&["log", "-1", "--format=%s"]).await?;
        if keep_git {
            clean_git(&git, into, commit).await?;
        }
        Ok::<_, Error>((message, from_lfs, tries))
    };
    let (message, from_lfs, tries) = tokio::time::timeout(LONGEST_FETCH, steps)
        .await
        .map_err(|_| Error::invalid("source", "Getting the source code took over 15 minutes."))??;
    if !keep_git {
        // Few builds need it, and it would end up in many images.
        tokio::fs::remove_dir_all(into.join(".git")).await?;
    }
    let (mut notes, in_lfs) = (from_lfs.notes(), !from_lfs.is_empty());
    if tries > 1 {
        let note = format!("The connection to the Git server broke. Try {tries} worked");
        notes.insert(0, note);
    }
    Ok(Commit { id: commit.to_owned(), message, notes, in_lfs, ..Default::default() })
}

/// Leaves only what Git needs to read the commit: no addresses, and nothing of the submodules.
async fn clean_git(git: &Git<'_>, top: &Path, commit: &str) -> Result<()> {
    // Each has a file that leads into the folder of the code above it. Without it, Git takes the
    // submodule for one that was not fetched. With it, Git would fail everywhere.
    let all = git.run(&["ls-files", "-s", "-z"]).await?;
    for line in all.split('\0').filter(|line| line.starts_with("160000 ")) {
        let Some((_, path)) = line.split_once('\t') else { continue };
        match tokio::fs::remove_file(top.join(path).join(".git")).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    let folder = top.join(".git");
    let mut entries = tokio::fs::read_dir(&folder).await?;
    while let Some(entry) = entries.next_entry().await? {
        if ["HEAD", "index", "objects", "refs", "shallow"].iter().any(|n| entry.file_name() == *n) {
            continue;
        }
        if entry.file_type().await?.is_dir() {
            tokio::fs::remove_dir_all(entry.path()).await?;
        } else {
            tokio::fs::remove_file(entry.path()).await?;
        }
    }
    let format = match commit.len() {
        64 => "\trepositoryformatversion = 1\n[extensions]\n\tobjectformat = sha256\n",
        _ => "\trepositoryformatversion = 0\n",
    };
    tokio::fs::write(folder.join("config"), format!("[core]\n\tbare = false\n{format}")).await?;
    Ok(())
}

/// The files of one repository.
struct Fetched<'a> {
    folder: PathBuf,
    /// How many submodules it is inside.
    depth: usize,
    /// What it was fetched with, if that was not without a sign-in.
    with: Option<&'a Remote>,
    /// Where it is from otherwise, as the code says.
    address: String,
}

/// Puts the files that a repository keeps in Git LFS in their places.
///
/// Like submodules, they come without a sign-in and never from a private network if the code names
/// the server. Only the repository's own address gets what the repository itself was fetched with.
async fn add_lfs(
    fetched: &Fetched<'_>,
    public: &Remote,
    top: &Path,
    reach: Reach,
    total: &mut Total,
) -> Result<()> {
    let folder = &fetched.folder;
    let git = Git::new(public, folder, Reach::new(false)).await?;
    // Git knows best what `.gitattributes` says about a file, and what a pattern means.
    let listed = git.output(&["ls-files", "-z", "--", IN_LFS]).await?;
    if listed.is_empty() {
        return Ok(());
    }
    let settings = LfsSettings::read(&git).await?;
    let mut skip = HashSet::new();
    for (patterns, matching) in [(&settings.exclude, true), (&settings.include, false)] {
        if patterns.is_empty() {
            continue;
        }
        let patterns: Vec<_> = patterns.iter().map(|p| format!("--exclude={p}")).collect();
        let args = ["ls-files", "-z", "-c", "-i"].into_iter();
        let args: Vec<_> =
            args.chain(patterns.iter().map(String::as_str)).chain(["--", IN_LFS]).collect();
        let found = git.output(&args).await?;
        let found: HashSet<_> = names(&found).map(Path::to_owned).collect();
        skip.extend(names(&listed).map(Path::to_owned).filter(|f| found.contains(f) == matching));
    }
    let root = folder.clone();
    let find = move || {
        let pointers = names(&listed).filter_map(|name| {
            let file = root.join(name);
            Pointer::read(&file).map(|pointer| (skip.contains(name), (file, pointer)))
        });
        pointers.partition::<Vec<_>, _>(|(skip, _)| *skip)
    };
    let (skipped, files) = tokio::task::spawn_blocking(find).await.internal()?;
    total.leave_out(skipped.len());
    if files.is_empty() {
        return Ok(());
    }

    let own;
    let (remote, reach) = match fetched.with {
        Some(remote) => (remote, reach),
        None => {
            own = Remote::parse(&fetched.address.as_str().into())?.without_access();
            (&own, Reach::new(false))
        }
    };
    let web = remote.web()?;
    let elsewhere = match &settings.address {
        Some(address) if !names_same(&web, address)? => Some(address),
        _ => None,
    };
    let store = match elsewhere {
        Some(address) => Store {
            home: Url::parse(address).internal()?,
            login: None,
            reach: Reach::new(false),
            named_by_code: true,
            follows: true,
            hidden: &[],
        },
        None => Store {
            home: lfs_of(&web),
            login: remote.login.as_ref(),
            reach,
            named_by_code: false,
            follows: !remote.exact,
            hidden: &remote.hidden,
        },
    };
    let files = files.into_iter().map(|(_, file)| file).collect();
    // The folder of a submodule may have a file with this name.
    store.get(files, top, &top.join(".git"), total).await
}

const IN_LFS: &str = ":(attr:filter=lfs)";

/// What the code says about Git LFS in `.lfsconfig`.
#[derive(Default)]
struct LfsSettings {
    address: Option<String>,
    include: Vec<String>,
    exclude: Vec<String>,
}

impl LfsSettings {
    async fn read(git: &Git<'_>) -> Result<Self> {
        let mut settings = Self::default();
        let all = git.settings_in(".lfsconfig", ".", 64 << 10).await?;
        let mut other = None;
        for line in all.split('\0') {
            let Some((name, value)) = line.split_once('\n') else { continue };
            let list = || {
                let parts = value.split(',').map(|part| part.trim().trim_end_matches('/'));
                parts.filter(|part| !part.is_empty()).map(str::to_owned).collect()
            };
            match name {
                "lfs.url" => settings.address = Some(value.trim().to_owned()),
                "remote.origin.lfsurl" => other = Some(value.trim().to_owned()),
                "lfs.fetchinclude" => settings.include = list(),
                "lfs.fetchexclude" => settings.exclude = list(),
                _ => {}
            }
        }
        settings.address = settings.address.or(other).filter(|address| !address.is_empty());
        Ok(settings)
    }
}

/// Where a repository's files in Git LFS are, if nothing else is said.
fn lfs_of(web: &Remote) -> Url {
    let mut url = Url::parse(&web.address).expect("web() made it from a URL");
    let path = url.path().trim_end_matches('/');
    let end = if path.ends_with(".git") { "/info/lfs" } else { ".git/info/lfs" };
    let path = format!("{path}{end}");
    url.set_path(&path);
    url
}

/// Whether the address of Git LFS in the code is the one that the repository has anyway.
fn names_same(web: &Remote, address: &str) -> Result<bool> {
    let repository = address.trim_end_matches('/');
    if web.is_at(repository.strip_suffix("/info/lfs").unwrap_or(repository)) {
        return Ok(true);
    }
    let is_web = Url::parse(address).is_ok_and(|url| matches!(url.scheme(), "https" | "http"));
    if is_web {
        return Ok(false);
    }
    let message = "The address for Git LFS in the file .lfsconfig must start with https://.";
    Err(Error::invalid("source", message))
}

/// Fills the empty folder of `git` with the files of one commit. Returns how many tries it took.
async fn get_commit(git: &Git<'_>, commit: &str) -> Result<usize> {
    git.run(&["init", "-q", "--template=", format_of(commit)]).await?;
    git.run(&["remote", "add", "origin", &git.remote.address]).await?;
    let mut waits = AGAIN.iter();
    while let Err(failure) =
        git.run(&["fetch", "-q", "--depth=1", "--no-tags", "origin", commit]).await
    {
        match waits.next() {
            Some(wait) if failure.may_pass() => tokio::time::sleep(*wait).await,
            _ => return Err(failure.explain(Some(commit))),
        }
    }
    git.run(&["checkout", "-q", "--detach", "FETCH_HEAD"]).await?;
    Ok(1 + AGAIN.len() - waits.len())
}

/// Fetches the submodules of the code in `top`, and those inside them, and the files that all
/// keep in Git LFS.
///
/// The code only decides which of the `private` addresses it means. Git never signs in at an address
/// that comes from the code, so it does not matter if Podnest and Git read one differently.
async fn add_submodules(
    remote: &Remote,
    top: &Path,
    reach: Reach,
    private: &[Secret],
) -> Result<Total> {
    let private = private
        .iter()
        .map(|url| Remote::parse(url).map(Remote::exactly))
        .collect::<Result<Vec<_>>>()?;
    let public = remote.without_access();
    let first =
        Fetched { folder: top.to_owned(), depth: 0, with: Some(remote), address: String::new() };
    let (mut all, mut signed_in, mut count) = (vec![first], vec![], 0);
    let mut from_lfs = Total::default();
    while let Some(fetched) = all.pop() {
        // A submodule that the code switched off is an empty folder.
        if fetched.folder.join(".git").exists() {
            add_lfs(&fetched, &public, top, reach, &mut from_lfs).await?;
        }
        let Fetched { folder, depth, .. } = fetched;
        if !folder.join(".gitmodules").exists() {
            continue;
        }
        let git = Git::new(&public, &folder, Reach::new(false)).await?;
        for Submodule { path, commit, address } in submodules(&git, reach.first_team).await? {
            count += 1;
            if count > MOST_SUBMODULES || depth == DEEPEST_SUBMODULE {
                return Err(Error::invalid(
                    "source",
                    format!(
                        "The code has more than {MOST_SUBMODULES} submodules, or more than \
                         {DEEPEST_SUBMODULE} inside each other."
                    ),
                ));
            }
            let wanted = private.iter().find(|remote| remote.is_at(&address));
            let Some(wanted) = wanted else {
                let args = ["--literal-pathspecs", "submodule", "update", "-q", "--init"];
                let args = [&args[..], &["--depth=1", "--", &path]].concat();
                git.run(&args).await.map_err(|failure| {
                    failure
                        .explain_submodule(&format!("the submodule \"{path}\""), reach.first_team)
                })?;
                // One that the code switched off has no files, and no `.gitmodules` either.
                let folder = folder.join(&path);
                all.push(Fetched { folder, depth: depth + 1, with: None, address });
                continue;
            };
            let place = empty_folder(&folder, &path)?;
            let git = Git::new(wanted, &place, reach).await?;
            get_commit(&git, &commit).await.map_err(|error| {
                let why = error.public_message();
                Error::invalid("source", format!("Could not get the submodule \"{path}\". {why}"))
            })?;
            signed_in.push(place.join(".git"));
            let with = Some(wanted);
            all.push(Fetched { folder: place, depth: depth + 1, with, address });
        }
    }
    // As for the code itself. Those of the others are in the `.git` folder above them.
    for git in signed_in {
        tokio::fs::remove_dir_all(git).await?;
    }
    Ok(from_lfs)
}

struct Submodule {
    path: String,
    commit: String,
    /// Without the "../" that it may start with.
    address: String,
}

/// The submodules of the commit in the folder of `git`, but not those inside them.
async fn submodules(git: &Git<'_>, first_team: bool) -> Result<Vec<Submodule>> {
    let names = git.settings_in(".gitmodules", "^submodule\\..*\\.path$", 1 << 20).await?;
    // This only writes down the addresses, and works out those that start with "../".
    git.run(&["submodule", "--quiet", "init"])
        .await
        .map_err(|failure| failure.explain_submodule("the submodules", first_team))?;
    let names: HashMap<_, _> = names
        .split('\0')
        .filter_map(|line| line.split_once('\n'))
        .filter_map(|(key, path)| {
            Some((path, key.strip_prefix("submodule.")?.strip_suffix(".path")?))
        })
        .collect();
    let mut all = vec![];
    // Git allows no path here that leads out of the folder.
    for line in git.run(&["ls-files", "-s", "-z"]).await?.split('\0') {
        let Some((entry, path)) = line.split_once('\t') else { continue };
        let Some(entry) = entry.strip_prefix("160000 ") else { continue };
        let commit = entry.split(' ').next().unwrap_or_default().to_owned();
        let address = match names.get(path) {
            Some(name) => {
                let key = format!("submodule.{name}.url");
                git.run(&["config", "--local", "--get", &key]).await.unwrap_or_default()
            }
            None => String::new(),
        };
        all.push(Submodule { path: path.to_owned(), commit, address });
    }
    Ok(all)
}

/// The folder of a submodule. Git made it empty, and a link must not lead anywhere else.
fn empty_folder(root: &Path, path: &str) -> Result<PathBuf> {
    let place = folder(root, path)?;
    if place != root.canonicalize()?.join(path) || std::fs::read_dir(&place)?.next().is_some() {
        let message = format!("The folder of the submodule \"{path}\" cannot be used.");
        return Err(Error::invalid("source", message));
    }
    Ok(place)
}

/// A Git address split into what may be seen and what may not.
pub(super) struct Remote {
    address: String,
    config: Secret,
    /// The header that signs in, which is also in `config`.
    login: Option<Secret>,
    /// Whether it must not lead to another repository.
    exact: bool,
    hidden: Vec<String>,
    /// Host and port, if it is reached with SSH.
    pub(super) ssh: Option<(String, u16)>,
    /// What signs in with SSH. Nothing that the code names ever gets it.
    key: Option<SshKey>,
}

impl Remote {
    fn at(At { url, key }: At) -> Result<Self> {
        Ok(Self { key: key.cloned(), ..Self::parse(url)? })
    }

    pub(super) fn parse(url: &Secret) -> Result<Self> {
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
            let name = host.rsplit('@').next().unwrap_or_default();
            return Ok(Self {
                address: text.into(),
                config: Secret::default(),
                login: None,
                exact: false,
                hidden: vec![],
                ssh: Some((name.into(), 22)),
                key: None,
            });
        };
        if !matches!(parsed.scheme(), "https" | "http" | "ssh") {
            return Err(wrong());
        }
        let host = parsed.host_str().filter(|host| !host.is_empty()).ok_or_else(wrong)?;
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let ssh = (parsed.scheme() == "ssh").then(|| (host.into(), parsed.port().unwrap_or(22)));
        // It becomes a part of the command that Git runs.
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-:".contains(c);
        if ssh.is_some() && !host.chars().all(plain) {
            return Err(wrong());
        }
        let mut remote = Self {
            address: String::new(),
            config: Secret::default(),
            login: None,
            exact: false,
            hidden: vec![text.into()],
            ssh,
            key: None,
        };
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
            remote.login = Some(format!("Basic {header}").into());
            parsed.set_username("").map_err(|_| wrong())?;
            parsed.set_password(None).map_err(|_| wrong())?;
            // Only for this repository, so that nothing else at its host ever gets it.
            remote.config = Secret::from(format!(
                "[http \"{parsed}\"]\n\textraHeader = Authorization: Basic {header}\n",
            ));
        } else if let Some(password) = parsed.password() {
            remote.hidden.push(password.to_owned());
        }
        remote.address = parsed.to_string();
        remote.hidden.push(remote.address.clone());
        remote.hidden.retain(|secret| !secret.is_empty());
        Ok(remote)
    }

    /// It never follows the host to another repository.
    fn exactly(self) -> Self {
        let config = format!("[http]\n\tfollowRedirects = false\n{}", self.config.expose());
        Self { config: config.into(), exact: true, ..self }
    }

    /// Whether another address means the same repository, maybe over SSH.
    fn is_at(&self, address: &str) -> bool {
        fn name(path: &str) -> String {
            // Most hosts do not tell capital letters apart. Podnest fetches its own address anyway.
            let path = path.trim_matches('/').to_lowercase();
            path.strip_suffix(".git").unwrap_or(&path).to_owned()
        }
        let Ok(own) = Url::parse(&self.address) else { return false };
        let same = |host: Option<&str>, path: &str| {
            let host = host.filter(|host| !host.is_empty());
            host.map(str::to_lowercase) == own.host_str().map(str::to_lowercase)
                && !name(path).is_empty()
                && name(path) == name(own.path())
        };
        match Url::parse(address) {
            Ok(url) if url.query().is_some() || url.fragment().is_some() => false,
            Ok(url) => match url.scheme() {
                "https" | "http" => {
                    url.port_or_known_default() == own.port_or_known_default()
                        && same(url.host_str(), url.path())
                }
                // The port is that of the SSH server.
                "ssh" => same(url.host_str(), url.path()),
                _ => false,
            },
            // user@host:path
            Err(_) => address.split_once(':').is_some_and(|(host, path)| {
                !host.contains('/') && same(host.rsplit('@').next(), &path.replace(' ', "%20"))
            }),
        }
    }

    fn without_access(&self) -> Self {
        Self {
            address: self.address.clone(),
            config: Secret::default(),
            login: None,
            exact: self.exact,
            hidden: self.hidden.clone(),
            ssh: None,
            key: None,
        }
    }

    /// The same repository at the address for browsers, which Git LFS uses. For one that is reached
    /// with SSH this is a guess, without a sign-in.
    fn web(&self) -> Result<Self> {
        let address = match (&self.ssh, Url::parse(&self.address)) {
            (None, Ok(_)) => self.address.clone(),
            (_, Ok(url)) => {
                format!("https://{}{}", url.host_str().unwrap_or_default(), url.path())
            }
            (_, Err(_)) => {
                let (host, path) = self.address.split_once(':').unwrap_or_default();
                let host = host.rsplit('@').next().unwrap_or_default();
                format!("https://{host}/{}", path.trim_start_matches('/'))
            }
        };
        Self::parse(&address.into())
    }
}

/// Git and every program that it started, such as `ssh`. They stop when this is dropped. On its own,
/// `ssh` would stay for as long as the server at its other end wants.
struct Group(Option<Pid>);

impl Group {
    fn of(child: &Child) -> Self {
        Self(child.id().and_then(|id| Pid::from_raw(id.try_into().ok()?)))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            // It fails if all of them ended, which is the usual case.
            let _ = kill_process_group(leader, Signal::KILL);
        }
    }
}

struct Git<'a> {
    config: tempfile::NamedTempFile,
    folder: &'a Path,
    remote: &'a Remote,
    reach: Reach,
    gate: Gate,
    /// What Git uses for SSH. Without it, SSH is switched off.
    ssh: Option<Ssh>,
}

impl<'a> Git<'a> {
    async fn new(remote: &'a Remote, folder: &'a Path, reach: Reach) -> Result<Self> {
        let gate = Gate::open(reach).await?;
        // A file instead of arguments, because every program on the server can read those. It is a
        // global setting, so submodules use the gate as well.
        let mut config = tempfile::NamedTempFile::new()?;
        write!(config, "[http]\n\tproxy = {}\n{}", gate.url(), remote.config.expose())?;
        let ssh = match &remote.ssh {
            None => None,
            Some((host, port)) => {
                // The first one that answers, because SSH gets only one.
                let found = gate::connect(reach, host, *port).await.map_err(unreachable)?;
                let key = remote.key.as_ref().ok_or_else(|| {
                    Error::invalid(
                        "source",
                        "This address uses SSH, which needs a deploy key. Make one in the \
                         settings, under Deploy key.",
                    )
                })?;
                Some(Ssh::new(key, *port, found.peer_addr()?.ip())?)
            }
        };
        Ok(Self { config, folder, remote, reach, gate, ssh })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command.env_clear();
        if let Some(ssh) = &self.ssh {
            command
                .env("GIT_SSH_COMMAND", &ssh.command)
                .env("GIT_ALLOW_PROTOCOL", "https:http:ssh");
        } else {
            command.env("GIT_ALLOW_PROTOCOL", "https:http");
        }
        for (name, value) in std::env::vars_os() {
            // Nothing else of Podnest's own settings is Git's business.
            let name_text = name.to_string_lossy().to_lowercase();
            // A proxy is left out, because "no_proxy" would lead past the gate.
            let keep = ["path", "home", "ssl_cert_file", "ssl_cert_dir", "git_ssl_cainfo"];
            if keep.contains(&name_text.as_str()) {
                command.env(name, value);
            }
        }
        command
            .args(args)
            .current_dir(self.folder)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.config.path())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .process_group(0)
            .kill_on_drop(true);
        command
    }

    async fn run(&self, args: &[&str]) -> Result<String, GitFailure> {
        Ok(String::from_utf8_lossy(&self.output(args).await?).trim().to_owned())
    }

    /// As it is, for the names of files, which can have any bytes.
    async fn output(&self, args: &[&str]) -> Result<Vec<u8>, GitFailure> {
        let mut command = self.command(args);
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command.spawn().map_err(|error| self.no_start(&error))?;
        let _group = Group::of(&child);
        let out = child.wait_with_output().await.map_err(|error| self.no_start(&error))?;
        if out.status.success() { Ok(out.stdout) } else { Err(self.refused(&out.stderr)) }
    }

    /// What `ls-remote` prints, and whether that was all.
    async fn list(&self, args: &[&str]) -> Result<(String, bool)> {
        let late = |_| Error::invalid("source", "The Git server did not answer within a minute.");
        let listed = self.run_up_to(args, MOST_LISTED);
        let listed = tokio::time::timeout(LONGEST_LIST, listed).await.map_err(late)?;
        listed.map_err(|failure| failure.explain(None))
    }

    /// Like `run`, for an answer that the server can make as long as it wants. Reads only whole lines
    /// up to `most` bytes, and says whether that was all.
    async fn run_up_to(&self, args: &[&str], most: usize) -> Result<(String, bool), GitFailure> {
        let mut command = self.command(args);
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| self.no_start(&error))?;
        let mut group = Some(Group::of(&child));
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        let answer = async {
            if let Some(stdout) = stdout {
                stdout.take(most as u64).read_to_end(&mut out).await?;
            }
            if out.len() >= most {
                group.take();
            }
            Ok::<_, std::io::Error>(())
        };
        let complaint = async {
            match stderr {
                Some(stderr) => stderr.take(64 << 10).read_to_end(&mut errors).await.map(drop),
                None => Ok(()),
            }
        };
        tokio::try_join!(answer, complaint).map_err(|error| self.failure(error.to_string()))?;
        let status = child.wait().await.map_err(|error| self.failure(error.to_string()))?;
        if out.len() >= most {
            out.truncate(out.iter().rposition(|byte| *byte == b'\n').unwrap_or_default());
            return Ok((String::from_utf8_lossy(&out).into_owned(), false));
        }
        if status.success() {
            return Ok((String::from_utf8_lossy(&out).trim().to_owned(), true));
        }
        Err(self.refused(&errors))
    }

    /// The settings in a file of the commit whose names fit `names`, as `name\nvalue\0`. Without such a
    /// file it is empty. Whoever can push decides how long the file is, and Git repeats the name of a
    /// section with each setting in it. So both have a limit.
    async fn settings_in(&self, file: &str, names: &str, most: usize) -> Result<String> {
        let long = || Error::invalid("source", format!("The file {file} in the code is too long."));
        let blob = format!("HEAD:{file}");
        let Ok(size) = self.run(&["cat-file", "-s", &blob]).await else {
            return Ok(String::new());
        };
        if size.parse::<usize>().map_or(true, |size| size > most) {
            return Err(long());
        }
        let args = ["config", "-z", "--blob", &blob, "--get-regexp", names];
        match self.run_up_to(&args, 4 * most).await {
            Ok((all, true)) => Ok(all),
            Ok((_, false)) => Err(long()),
            // Nothing in it has such a name.
            Err(_) => Ok(String::new()),
        }
    }

    fn no_start(&self, error: &std::io::Error) -> GitFailure {
        self.failure(format!("git did not start: {error}"))
    }

    fn refused(&self, errors: &[u8]) -> GitFailure {
        let mut text = String::from_utf8_lossy(errors).trim().to_owned();
        for secret in &self.remote.hidden {
            text = text.replace(secret, "***");
        }
        self.failure(text)
    }

    fn failure(&self, text: String) -> GitFailure {
        GitFailure {
            text,
            problem: self.gate.problem(),
            may_quote: self.reach.first_team,
            over_ssh: self.ssh.is_some(),
        }
    }
}

pub(super) fn unreachable(problem: Unreachable) -> Error {
    let message = match problem.refusal("The Git server") {
        Some(refusal) => refusal.public_message(),
        None => "The Git server could not be reached. Check the address.".into(),
    };
    Error::invalid("source", message)
}

struct GitFailure {
    /// What Git said, with nothing secret in it.
    text: String,
    problem: Option<Unreachable>,
    /// Others could use Git's words to read what Podnest can reach and they cannot.
    may_quote: bool,
    over_ssh: bool,
}

/// What Git and its helpers say, in small letters, when the repository is not there for Podnest.
const NO_ACCESS: [&str; 6] = [
    "authentication failed",
    "could not read username",
    "could not read password",
    "permission denied",
    "not found",
    "error: 403",
];

/// The same for a connection that broke, and for a server that has a bad moment.
const BROKEN: [&str; 12] = [
    "early eof",
    "rpc failed",
    "could not resolve",
    "connection reset",
    "connection closed",
    "connection timed out",
    "operation timed out",
    "empty reply from server",
    "recv failure",
    "unexpected disconnect",
    "hung up unexpectedly",
    "requested url returned error: 5",
];

impl GitFailure {
    /// Whether the same can work a moment later.
    fn may_pass(&self) -> bool {
        match self.problem {
            Some(Unreachable::Refused(_)) => false,
            Some(Unreachable::Failed) => true,
            None => {
                let text = self.text.to_lowercase();
                let any = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
                any(&BROKEN) && !any(&NO_ACCESS)
            }
        }
    }

    fn explain_submodule(self, what: &str, may_quote: bool) -> Error {
        let mut text = format!(
            "Could not get {what}. A submodule must be public and use https, or a person must name \
             its repository in the app's settings, under private submodules."
        );
        if let Some(Unreachable::Refused(_)) = self.problem {
            text += " This one is in a private network or on this server.";
        } else if let (true, Some(last)) = (may_quote, self.text.lines().last()) {
            text += &format!(" Git says: {last}");
        }
        Error::invalid("source", text)
    }

    fn explain(self, commit: Option<&str>) -> Error {
        if self.problem.is_some() {
            return self.into();
        }
        let text = self.text.to_lowercase();
        let any = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
        let gone =
            ["not our ref", "couldn't find remote ref", "no such remote ref", "unadvertised"];
        if let Some(commit) = commit
            && any(&gone)
        {
            let short = &commit[..7];
            return Error::invalid(
                "commit",
                format!("The commit {short} is not in the repository any more."),
            );
        }
        if self.over_ssh
            && let Some(error) = ssh::explain(&text)
        {
            return error;
        }
        if any(&NO_ACCESS) {
            return Error::invalid(
                "source",
                "The repository does not exist, or Podnest has no access to it.",
            );
        }
        self.into()
    }
}

impl From<GitFailure> for Error {
    fn from(failure: GitFailure) -> Self {
        if let Some(problem) = failure.problem {
            return unreachable(problem);
        }
        if !failure.may_quote {
            return Error::invalid(
                "source",
                "Could not get the source code. Check the address and the submodules.",
            );
        }
        let last = failure.text.lines().last().unwrap_or("Git gave no reason");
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
    app: &str,
    context: &Path,
    extra: &[(impl AsRef<str>, Vec<u8>)],
) -> std::io::Result<()> {
    let mut tar = tar::Builder::new(to);
    add_folder(&mut tar, app, context, Path::new(&format!("{prefix}/app")))?;
    let mut folder = header(tar::EntryType::Directory, 0o755);
    tar.append_data(&mut folder, format!("{prefix}/extra/"), std::io::empty())?;
    for (name, bytes) in extra {
        let mut file = header(tar::EntryType::Regular, 0o644);
        file.set_size(bytes.len() as u64);
        file.set_mtime(date_of(app, &bytes[..])?);
        tar.append_data(&mut file, format!("{prefix}/extra/{}", name.as_ref()), &bytes[..])?;
    }
    tar.into_inner()?.flush()
}

fn add_folder<W: Write>(
    tar: &mut tar::Builder<W>,
    app: &str,
    from: &Path,
    to: &Path,
) -> std::io::Result<()> {
    let mut folder = header(tar::EntryType::Directory, 0o755);
    tar.append_data(&mut folder, to.join(""), std::io::empty())?;
    let mut entries = std::fs::read_dir(from)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let (path, kind) = (entry.path(), entry.file_type()?);
        // Not as text, because a name can have any bytes.
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            add_folder(tar, app, &path, &target)?;
        } else if kind.is_symlink() {
            let mut link = header(tar::EntryType::Symlink, 0o777);
            tar.append_link(&mut link, target, std::fs::read_link(&path)?)?;
        } else if kind.is_file() {
            let mut open = File::open(&path)?;
            let meta = open.metadata()?;
            let runs = meta.permissions().mode() & 0o100 != 0;
            let mut file = header(tar::EntryType::Regular, if runs { 0o755 } else { 0o644 });
            file.set_size(meta.len());
            file.set_mtime(date_of(app, &open)?);
            open.rewind()?;
            tar.append_data(&mut file, target, open)?;
        }
    }
    Ok(())
}

/// The same owner for every file, so that BuildKit finds its cache again.
fn header(kind: tar::EntryType, mode: u32) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_size(0);
    header.set_mtime(OLDEST);
    header
}

/// A date that stands for the content of a file.
///
/// BuildKit keeps the files of the last build, of any app, and takes a new one with the same path,
/// size and date for the same file. With real dates or a fixed one, a build could get an old file,
/// or one from another app. An app keeps the dates, so people can read those of their own files. The
/// salt and the app keep them from learning the date of a file in another app.
fn date_of(app: &str, mut content: impl Read) -> std::io::Result<u64> {
    static SALT: LazyLock<String> = LazyLock::new(|| podnest_core::new_id("salt"));
    let mut hash = Sha256::new();
    for part in [&SALT, app] {
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    }
    let mut part = vec![0; 64 * 1024];
    loop {
        match content.read(&mut part)? {
            0 => break,
            size => hash.update(&part[..size]),
        }
    }
    let hash = hash.finalize();
    let number = u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]]);
    Ok(OLDEST + u64::from(number) % YEARS)
}

/// All files in a small tar archive. A file may say that it is larger than the archive.
pub fn unpack_all(tar: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for file in tar::Archive::new(tar).entries().internal()? {
        let mut file = file.internal()?;
        if !file.header().entry_type().is_file() {
            continue;
        }
        let path = file.path().internal()?.into_owned();
        let plain = path.components().all(|part| matches!(part, Component::Normal(_)));
        let name = path.to_str().filter(|_| plain).context("a file with a strange name")?;
        if file.size() > tar.len() as u64 {
            return Err(anyhow!("{name} is larger than its archive").into());
        }
        let mut bytes = vec![];
        file.read_to_end(&mut bytes)?;
        files.insert(name.to_owned(), bytes);
    }
    Ok(files)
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
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Remote {
        Remote::parse(&url.into()).unwrap()
    }

    #[test]
    fn a_named_repository_is_told_apart_from_others() {
        let own = parse("https://x:token@git.acme.test/team/lib.git");
        for same in [
            "https://git.acme.test/team/lib",
            "https://ada@GIT.acme.test:443/Team/lib.git/",
            "ssh://git@git.acme.test:2222/team/lib.git",
            "git@git.acme.test:team/lib.git",
        ] {
            assert!(own.is_at(same), "{same}");
        }
        for other in [
            "",
            "https://git.acme.test",
            "https://git.acme.test/team/lib-secret",
            "https://git.acme.test/team/lib/secret",
            "https://git.acme.test/other/team/lib",
            "https://git.acme.test/team/lib.git/../secret",
            "https://git.acme.test/team/secret?/team/lib",
            "https://git.acme.test/team/secret#/team/lib",
            "https://git.acme.test:8443/team/lib",
            "http://git.acme.test/team/lib",
            "https://git.acme.test.evil.test/team/lib",
            "https://git.acme.test@evil.test/team/lib",
            "https://evil.test/team/lib",
            "https://evil.test\\@git.acme.test/team/lib",
            "git@evil.test:team/lib",
            "git.acme.test/team/lib",
            "file:///team/lib",
            "ext::sh -c x",
        ] {
            assert!(!own.is_at(other), "{other}");
        }
    }

    #[test]
    fn a_submodule_goes_only_into_its_own_empty_folder() {
        let (code, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let root = code.path();
        std::fs::create_dir_all(root.join("libs/a")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.join("away")).unwrap();
        std::os::unix::fs::symlink(root.join("libs"), root.join("near")).unwrap();
        assert!(empty_folder(root, "libs/a").is_ok());
        for path in ["libs", "away", "near", "near/a", "../x", "libs/b"] {
            assert!(empty_folder(root, path).is_err(), "{path}");
        }
    }

    #[test]
    fn only_plain_files_come_out_of_a_build() {
        let mut tar = tar::Builder::new(vec![]);
        for (kind, name, size) in [
            (tar::EntryType::Directory, "assets/", 0),
            (tar::EntryType::Regular, "assets/a.conf", 5),
            (tar::EntryType::Symlink, "link", 0),
        ] {
            let mut header = header(kind, 0o644);
            header.set_size(size);
            if kind == tar::EntryType::Symlink {
                header.set_link_name("/etc/passwd").unwrap();
            }
            tar.append_data(&mut header, name, &b"hello"[..size as usize]).unwrap();
        }
        let found = unpack_all(&tar.into_inner().unwrap()).unwrap();
        assert_eq!(found, [("assets/a.conf".to_owned(), b"hello".to_vec())].into());
    }

    #[test]
    fn the_token_is_taken_out_of_the_address() {
        let remote = parse("https://x-access-token:p%40ss+1@github.com/a/b.git");
        assert_eq!(remote.address, "https://github.com/a/b.git");
        let header = BASE64_STANDARD.encode("x-access-token:p@ss+1");
        assert_eq!(
            remote.config.expose(),
            format!(
                "[http \"https://github.com/a/b.git\"]\n\textraHeader = Authorization: Basic \
                 {header}\n"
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
    fn an_ssh_address_names_its_server() {
        let ssh = |url: &str| parse(url).ssh.unwrap();
        assert_eq!(ssh("git@git.test:a/b.git"), ("git.test".into(), 22));
        assert_eq!(ssh("ssh://git@git.test:2222/a.git"), ("git.test".into(), 2222));
        assert_eq!(ssh("ssh://git@[2606:4700::1]/a.git"), ("2606:4700::1".into(), 22));
        assert!(parse("https://git.test/a.git").ssh.is_none());
        // Git gives the command to a shell.
        for url in ["ssh://git@a$(id)/b.git", "ssh://git@a;id/b.git", "git@a`id`:b.git"] {
            assert!(Remote::parse(&url.into()).is_err(), "{url}");
        }
    }

    /// BuildKit takes a file with the same path, size and date for the same file.
    #[test]
    fn a_date_changes_with_the_content() {
        let dir = tempfile::tempdir().unwrap();
        let dates_of = |app: &str, own: &str, extra: &str| -> Vec<u64> {
            std::fs::write(dir.path().join("page"), own).unwrap();
            let mut bytes = vec![];
            let extra = [("Dockerfile", extra.into())];
            pack(&mut bytes, "work/1", app, dir.path(), &extra).unwrap();
            let mut archive = tar::Archive::new(&bytes[..]);
            let entries = archive.entries().unwrap().map(|entry| entry.unwrap());
            let files = entries.filter(|e| e.header().entry_type().is_file());
            files.map(|entry| entry.header().mtime().unwrap()).collect()
        };
        let dates = |own, extra| dates_of("shop", own, extra);
        let [first, second] = [dates("one", "FROM x"), dates("two", "FROM y")];
        assert_eq!(first.len(), 2);
        assert!(first[0] != second[0] && first[1] != second[1], "{first:?} {second:?}");
        assert_eq!(first, dates("one", "FROM x"));
        // Otherwise a person could put a file in an own app to learn the date of the same file in
        // another one.
        let other = dates_of("blog", "one", "FROM x");
        assert!(first[0] != other[0] && first[1] != other[1], "{first:?} {other:?}");
    }

    #[test]
    fn packed_links_stay_links() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("link")).unwrap();
        let mut bytes = vec![];
        pack(&mut bytes, "work/1", "shop", dir.path(), &[("Dockerfile", b"FROM x".to_vec())])
            .unwrap();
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
