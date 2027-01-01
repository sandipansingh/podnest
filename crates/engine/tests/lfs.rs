//! Repositories that keep files in Git LFS. The stand-in gives out code and files over HTTP, and
//! writes down what it was asked for.

mod git_host;
mod world;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use podnest_core::{Error, Result, Secret};
use podnest_engine::build::{Commit, fetch};
use podnest_integrations::network::{Reach, allow_this_machine};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

const TOKEN: &str = "ghs_hunter2";
const ATTRIBUTES: (&str, &str) = (".gitattributes", "*.png filter=lfs diff=lfs merge=lfs -text\n");
const GB: u64 = 1 << 30;

fn id(content: &str) -> String {
    hex::encode(Sha256::digest(content))
}

fn pointer_of(id: &str, size: u64) -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{id}\nsize {size}\n")
}

fn pointer(content: &str) -> String {
    pointer_of(&id(content), content.len() as u64)
}

fn git(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        // Some machines have Git LFS here, which adds hooks and filters of its own.
        .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_NOSYSTEM", "1")])
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[derive(Clone, Debug)]
struct Asked {
    path: String,
    login: String,
    /// What the answer about a file told the client to send along.
    ticket: String,
}

/// How the server answers for files. `{own}` and `{id}` stand for its address and the file.
#[derive(Clone)]
struct Answers {
    href: String,
    headers: Value,
    /// Instead of the files, for the first request about them.
    refuse: Option<(u16, String)>,
    /// Leads the first request about files elsewhere.
    moved: Option<String>,
    /// Each file is first asked for at `/objects`, which leads here.
    redirect: Option<String>,
    /// So many answers fail before one is right.
    failures: usize,
}

struct Server {
    folder: TempDir,
    address: String,
    asked: Arc<Mutex<Vec<Asked>>>,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    answers: Arc<Mutex<Answers>>,
}

#[derive(Clone)]
struct Shared {
    root: std::path::PathBuf,
    address: String,
    asked: Arc<Mutex<Vec<Asked>>>,
    files: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    answers: Arc<Mutex<Answers>>,
}

impl Server {
    async fn start() -> Self {
        allow_this_machine();
        let folder = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let answers = Answers {
            href: "{own}/objects/{id}".into(),
            headers: json!({ "Authorization": "RemoteAuth t1", "X-Ticket": "t1" }),
            refuse: None,
            moved: None,
            redirect: None,
            failures: 0,
        };
        let (asked, files) = (Arc::default(), Arc::default());
        let answers = Arc::new(Mutex::new(answers));
        let server = Self { folder, address, asked, files, answers };
        let shared = Shared {
            root: server.folder.path().to_owned(),
            address: server.address.clone(),
            asked: server.asked.clone(),
            files: server.files.clone(),
            answers: server.answers.clone(),
        };
        let router = Router::new().fallback(answer).with_state(shared);
        tokio::spawn(async move { axum::serve(listener, router).await });
        server
    }

    /// Puts a file into the store and gives its pointer.
    fn keep(&self, content: &str) -> String {
        self.files.lock().unwrap().insert(id(content), content.into());
        pointer(content)
    }

    fn answers(&self, change: impl FnOnce(&mut Answers)) {
        change(&mut self.answers.lock().unwrap());
    }

    /// The first commit of a new repository, which may link to others: path, address and commit.
    fn commit(&self, name: &str, files: &[(&str, &str)], links: &[(&str, &str, &str)]) -> String {
        let folder = self.folder.path().join(name);
        fs::remove_dir_all(&folder).ok();
        fs::create_dir(&folder).unwrap();
        git(&folder, &["init", "-q"]);
        for (path, content) in files {
            let file = folder.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, content).unwrap();
        }
        let modules = links.iter().map(|(path, url, _)| {
            format!("[submodule \"{path}\"]\n\tpath = {path}\n\turl = {url}\n")
        });
        let modules: String = modules.collect();
        if !modules.is_empty() {
            fs::write(folder.join(".gitmodules"), modules).unwrap();
        }
        git(&folder, &["add", "-A"]);
        for (path, _, commit) in links {
            let link = format!("160000,{commit},{path}");
            git(&folder, &["update-index", "--add", "--cacheinfo", &link]);
        }
        git(&folder, &["commit", "-q", "-m", "files"]);
        git(&folder, &["rev-parse", "HEAD"])
    }

    fn url(&self, name: &str) -> Secret {
        self.address.replace("//", &format!("//x-access-token:{TOKEN}@")).into_url(name)
    }

    async fn get(&self, commit: &str) -> (Result<Commit>, TempDir) {
        self.get_as(commit, Reach::new(true), &[]).await
    }

    async fn get_as(
        &self,
        commit: &str,
        reach: Reach,
        private: &[Secret],
    ) -> (Result<Commit>, TempDir) {
        let into = tempfile::tempdir().unwrap();
        let got = fetch(&self.url("shop"), commit, into.path(), reach, private).await;
        (got, into)
    }

    /// Why a commit could not be fetched.
    async fn refused(&self, commit: &str) -> String {
        refused(self.get(commit).await.0)
    }

    /// The requests since the last call that were not Git's own.
    fn asked(&self) -> Vec<Asked> {
        let mut all = std::mem::take(&mut *self.asked.lock().unwrap());
        all.retain(|asked| asked.path.contains("/info/lfs/") || !asked.path.contains(".git/"));
        all
    }
}

trait IntoUrl {
    fn into_url(self, name: &str) -> Secret;
}

impl IntoUrl for String {
    fn into_url(self, name: &str) -> Secret {
        format!("{self}/{name}.git").into()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
    let error: Error = result.unwrap_err();
    let all = format!("{error} {error:?} {}", error.public_message());
    assert!(!all.contains(TOKEN), "{all}");
    error.public_message()
}

/// All but the repositories `public` and `elsewhere` ask for the token.
async fn answer(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let header = |name: &str| headers.get(name).map_or("", |value| value.to_str().unwrap());
    let path = uri.path().to_owned();
    let login = header(AUTHORIZATION.as_str()).to_owned();
    let ticket = header("x-ticket").to_owned();
    shared.asked.lock().unwrap().push(Asked { path: path.clone(), login: login.clone(), ticket });
    let answers = shared.answers.lock().unwrap().clone();

    if let Some(id) = path.strip_prefix("/objects/").or_else(|| path.strip_prefix("/stored/")) {
        if answers.failures > 0 {
            shared.answers.lock().unwrap().failures -= 1;
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if let (Some(to), true) = (&answers.redirect, path.starts_with("/objects/")) {
            let to = to.replace("{own}", &shared.address).replace("{id}", id);
            return (StatusCode::FOUND, [("location", to)]).into_response();
        }
        return match shared.files.lock().unwrap().get(id) {
            Some(content) => content.clone().into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }

    let open = path.starts_with("/public.git/") || path.starts_with("/elsewhere");
    let token = BASE64_STANDARD.encode(format!("x-access-token:{TOKEN}"));
    if !open && login != format!("Basic {token}") {
        let ask = [("www-authenticate", "Basic realm=\"x\"")];
        return (StatusCode::UNAUTHORIZED, ask).into_response();
    }
    if !path.ends_with("/objects/batch") {
        let (name, rest) = path[1..].split_once(".git/").unwrap();
        let path = format!("/{name}/.git/{rest}");
        return git_host::backend(&shared.root, &path, method, &uri, &headers, &body).await;
    }

    if let Some(to) = answers.moved.filter(|to| !to.ends_with(&path)) {
        return (StatusCode::TEMPORARY_REDIRECT, [("location", to)]).into_response();
    }
    if let Some((status, message)) = answers.refuse {
        let status = StatusCode::from_u16(status).unwrap();
        return (status, axum::Json(json!({ "message": message }))).into_response();
    }
    for name in ["accept", "content-type"] {
        assert_eq!(header(name), "application/vnd.git-lfs+json");
    }
    let wanted: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(wanted["operation"], "download");
    let files = shared.files.lock().unwrap();
    let objects = wanted["objects"].as_array().unwrap();
    assert!(objects.len() <= 100);
    let objects = objects.iter().map(|object| {
        let id = object["oid"].as_str().unwrap();
        if !files.contains_key(id) {
            let error = json!({ "code": 404, "message": "Object does not exist" });
            return json!({ "oid": id, "size": object["size"], "error": error });
        }
        let href = answers.href.replace("{own}", &shared.address).replace("{id}", id);
        let action = json!({ "href": href, "header": answers.headers });
        json!({ "oid": id, "size": object["size"], "actions": { "download": action } })
    });
    let objects: Vec<_> = objects.collect();
    axum::Json(json!({ "transfer": "basic", "objects": objects })).into_response()
}

fn read(folder: &TempDir, path: &str) -> String {
    fs::read_to_string(folder.path().join(path)).unwrap()
}

#[tokio::test]
async fn a_picture_is_there_and_not_its_pointer() {
    let server = Server::start().await;
    let (one, two) = (server.keep("picture one"), server.keep("picture two"));
    let commit = server.commit(
        "shop",
        &[
            ATTRIBUTES,
            ("img/a b\n.png", &one),
            ("again.png", &one),
            ("tool.png", &two),
            ("real.png", "added without LFS"),
            ("docs/example.txt", &one),
        ],
        &[],
    );
    let folder = server.folder.path().join("shop");
    git(&folder, &["update-index", "--chmod=+x", "tool.png"]);
    git(&folder, &["commit", "-q", "-m", "x"]);
    assert_ne!(commit, git(&folder, &["rev-parse", "HEAD"]));
    let commit = git(&folder, &["rev-parse", "HEAD"]);

    let (got, into) = server.get(&commit).await;
    let got = got.unwrap();
    assert!(got.in_lfs);
    assert_eq!(read(&into, "img/a b\n.png"), "picture one");
    assert_eq!(read(&into, "again.png"), "picture one");
    assert_eq!(read(&into, "tool.png"), "picture two");
    assert_eq!(read(&into, "real.png"), "added without LFS");
    assert_eq!(read(&into, "docs/example.txt"), one);
    let mode = |path| fs::metadata(into.path().join(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("tool.png"), mode("again.png")), (0o755, 0o644));
    assert!(!into.path().join(".git").exists());
    assert_eq!(got.notes.len(), 1);
    assert!(got.notes[0].contains("3 files") && got.notes[0].contains("Git LFS"), "{got:?}");

    // One question, and each file once, with what the answer said and not with the token.
    let asked = server.asked();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!(asked[0].path, "/shop.git/info/lfs/objects/batch");
    for file in &asked[1..] {
        assert_eq!((&*file.login, &*file.ticket), ("RemoteAuth t1", "t1"));
    }
}

#[tokio::test]
async fn code_without_lfs_asks_nobody() {
    let server = Server::start().await;
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.txt", "a")], &[]);
    let (got, _into) = server.get(&commit).await;
    let got = got.unwrap();
    assert!(!got.in_lfs && got.notes.is_empty(), "{got:?}");
    assert!(server.asked().is_empty());
}

#[tokio::test]
async fn more_files_than_fit_into_one_question() {
    let server = Server::start().await;
    let files: Vec<_> = (0..230).map(|n| (format!("{n}.png"), format!("picture {n}"))).collect();
    let pointers: Vec<_> = files.iter().map(|(_, content)| server.keep(content)).collect();
    let mut all = vec![ATTRIBUTES];
    all.extend(files.iter().zip(&pointers).map(|((name, _), pointer)| (&**name, &**pointer)));
    let commit = server.commit("shop", &all, &[]);
    let (got, into) = server.get(&commit).await;
    got.unwrap();
    for (name, content) in &files {
        assert_eq!(read(&into, name), *content);
    }
}

/// The token goes to a file only at the server that asked for it, and only if nothing else is said.
#[tokio::test]
async fn the_token_goes_nowhere_else() {
    let (server, other) = (Server::start().await, Server::start().await);
    let picture = server.keep("a picture");
    other.keep("a picture");
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.png", &picture)], &[]);

    server.answers(|answers| answers.headers = Value::Null);
    server.get(&commit).await.0.unwrap();
    assert!(server.asked()[1].login.starts_with("Basic "));

    server.answers(|answers| answers.href = format!("{}/objects/{{id}}", other.address));
    server.get(&commit).await.0.unwrap();
    assert_eq!(other.asked()[0].login, "");

    // What the server said for a file is for its own address, not for where that leads.
    let href = "{own}/objects/{id}".to_owned();
    server.answers(|answers| {
        answers.href = href;
        answers.headers = json!({ "Authorization": "RemoteAuth t1", "X-Ticket": "t1" });
        answers.redirect = Some(format!("{}/stored/{{id}}", other.address));
    });
    let (got, into) = server.get(&commit).await;
    got.unwrap();
    assert_eq!(read(&into, "a.png"), "a picture");
    let asked = other.asked();
    assert_eq!((&*asked[0].login, &*asked[0].ticket), ("", ""));

    // Nor does the first question take it along.
    server.asked();
    let moved = format!("{}/elsewhere.git/info/lfs/objects/batch", other.address);
    server.answers(|answers| (answers.redirect, answers.moved) = (None, Some(moved)));
    let (got, into) = server.get(&commit).await;
    got.unwrap();
    assert_eq!(read(&into, "a.png"), "a picture");
    assert!(other.asked().iter().all(|asked| !asked.login.starts_with("Basic")));
}

/// Whoever can push chooses this address.
#[tokio::test]
async fn another_address_in_the_code_gets_no_sign_in() {
    let (server, other) = (Server::start().await, Server::start().await);
    let (picture, port) = (server.keep("a picture"), other.address.rsplit(':').next().unwrap());
    other.keep("a picture");
    let commit = |url: &str| {
        let config = format!("[lfs]\n\turl = {url}\n");
        let files = [ATTRIBUTES, ("a.png", &*picture), (".lfsconfig", &*config)];
        server.commit("shop", &files, &[])
    };

    let (got, into) = server.get(&commit(&format!("{}/elsewhere", other.address))).await;
    got.unwrap();
    assert_eq!(read(&into, "a.png"), "a picture");
    assert!(server.asked().is_empty());
    let asked = other.asked();
    assert_eq!((&*asked[0].path, &*asked[0].login), ("/elsewhere/objects/batch", ""));

    // Another repository at the same host.
    let message = server.refused(&commit(&format!("{}/secret.git/info/lfs", server.address))).await;
    assert!(message.contains(".lfsconfig"), "{message}");
    assert!(server.asked().iter().all(|asked| asked.login.is_empty()));

    // Even for the first team, because a stranger's pull request could ask for it.
    for url in ["http://10.0.0.5/lfs", &*format!("http://0.0.0.0:{port}/elsewhere")] {
        let message = server.refused(&commit(url)).await;
        assert!(message.contains("private network or on this server"), "{url}: {message}");
    }
    for url in ["ssh://git@example.com/a.git", "file:///etc", "ext::id", "/etc"] {
        let message = server.refused(&commit(url)).await;
        assert!(message.contains("https"), "{url}: {message}");
    }
    assert!(other.asked().is_empty());

    // It names what is the address anyway.
    for url in ["/shop.git/info/lfs", "/shop/info/lfs/", "/shop.git"] {
        let (got, into) = server.get(&commit(&format!("{}{url}", server.address))).await;
        got.unwrap();
        assert_eq!(read(&into, "a.png"), "a picture", "{url}");
        assert_eq!(server.asked()[0].path, "/shop.git/info/lfs/objects/batch");
    }
}

/// The Git server is one that somebody typed, and may lead only to itself inside this network.
#[tokio::test]
async fn a_file_is_never_taken_from_a_private_network() {
    let server = Server::start().await;
    let port = server.address.rsplit(':').next().unwrap();
    let picture = server.keep("a picture");
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.png", &picture)], &[]);
    for host in ["10.0.0.5".to_owned(), format!("0.0.0.0:{port}")] {
        let to = format!("http://{host}/stored/{{id}}");
        server.answers(|answers| answers.href = to.clone());
        let message = server.refused(&commit).await;
        assert!(message.contains("private network or on this server"), "{host}: {message}");
        server.answers(|answers| {
            answers.href = "{own}/objects/{id}".into();
            answers.redirect = Some(to);
        });
        let message = server.refused(&commit).await;
        assert!(message.contains("private network or on this server"), "{host}: {message}");
        server.answers(|answers| answers.redirect = None);
    }
    server.answers(|answers| answers.href = "file:///etc/passwd".into());
    assert!(server.refused(&commit).await.contains("Git LFS"));
}

#[tokio::test]
async fn a_wrong_file_is_not_used() {
    let server = Server::start().await;
    let picture = server.keep("a picture");
    let commit = server.commit("shop", &[ATTRIBUTES, ("img/a.png", &picture)], &[]);
    for wrong in ["A picture", "a picture and more", "a pic", ""] {
        server.files.lock().unwrap().insert(id("a picture"), wrong.into());
        let message = server.refused(&commit).await;
        assert!(
            message.contains("\"img/a.png\"") && message.contains("not the right"),
            "{message}"
        );
    }
    server.files.lock().unwrap().clear();
    let message = server.refused(&commit).await;
    assert!(message.contains("\"img/a.png\"") && message.contains("does not have"), "{message}");
    // How to get along without it.
    assert!(message.contains("lfs.fetchexclude"), "{message}");
}

#[tokio::test]
async fn a_short_failure_is_tried_again() {
    let server = Server::start().await;
    let picture = server.keep("a picture");
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.png", &picture)], &[]);
    server.answers(|answers| answers.failures = 1);
    let (got, into) = server.get(&commit).await;
    got.unwrap();
    assert_eq!(read(&into, "a.png"), "a picture");
    server.answers(|answers| answers.failures = 100);
    assert!(server.refused(&commit).await.contains("502"));
}

#[tokio::test]
async fn only_the_first_team_reads_what_the_server_said() {
    let server = Server::start().await;
    let picture = server.keep("a picture");
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.png", &picture)], &[]);
    let words = format!("over its data quota {TOKEN}");
    server.answers(|answers| answers.refuse = Some((403, words)));
    let message = server.refused(&commit).await;
    assert!(message.contains("403") && message.contains("over its data quota ***"), "{message}");
    let message = refused(server.get_as(&commit, Reach::new(false), &[]).await.0);
    assert!(message.contains("403") && !message.contains("quota"), "{message}");
}

#[tokio::test]
async fn too_much_is_refused_before_anything_is_loaded() {
    let server = Server::start().await;
    let ids = [id("one"), id("two")];
    let half = pointer_of(&ids[0], GB + 1);
    let files = [ATTRIBUTES, ("a.png", &*half), ("b.png", &*pointer_of(&ids[1], GB + 1))];
    let commit = server.commit("shop", &files, &[]);
    let message = server.refused(&commit).await;
    assert!(message.contains("2 GB") && message.contains("lfs.fetchexclude"), "{message}");

    // A copy takes room too.
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.png", &half), ("b.png", &half)], &[]);
    assert!(server.refused(&commit).await.contains("2 GB"));
    let endless = pointer_of(&ids[0], u64::MAX);
    let commit = server.commit("shop", &[ATTRIBUTES, ("a.png", &endless), ("b.png", &half)], &[]);
    assert!(server.refused(&commit).await.contains("2 GB"));
    assert!(server.asked().is_empty());
}

#[tokio::test]
async fn a_repository_can_leave_files_out() {
    let server = Server::start().await;
    let (small, large) = (server.keep("small"), pointer("nobody has this one"));
    let mut files = vec![
        ATTRIBUTES,
        ("web/a.png", &*small),
        ("raw/deep/b.png", &*large),
        ("web/c.raw.png", &*large),
    ];
    for config in [
        "[lfs]\n\tfetchexclude = raw, *.raw.png\n",
        "[lfs]\n\tfetchexclude = /raw/**,web/*.raw.png\n",
        "[lfs]\n\tfetchinclude = web\n\tfetchexclude = *.raw.png\n",
    ] {
        files.push((".lfsconfig", config));
        let (got, into) = server.get(&server.commit("shop", &files, &[])).await;
        let notes = got.unwrap().notes.join("\n");
        assert_eq!(read(&into, "web/a.png"), "small", "{config}");
        assert_eq!(read(&into, "raw/deep/b.png"), large, "{config}");
        assert!(notes.contains("2 files") && notes.contains(".lfsconfig"), "{notes}");
        files.pop();
    }
}

#[tokio::test]
async fn a_submodule_brings_its_own_files() {
    let server = Server::start().await;
    let (one, two) = (server.keep("one"), server.keep("two"));
    let public = server.commit("public", &[ATTRIBUTES, ("a.png", &one)], &[]);
    let private = server.commit("lib", &[ATTRIBUTES, ("a.png", &two)], &[]);
    let links = [("p", "../public.git", &*public), ("libs/l", "../lib.git", &*private)];
    let commit = server.commit("shop", &[("x", "x")], &links);
    let named = [server.url("lib")];
    let (got, into) = server.get_as(&commit, Reach::new(true), &named).await;
    let got = got.unwrap();
    assert!(got.in_lfs);
    assert_eq!((read(&into, "p/a.png"), read(&into, "libs/l/a.png")), ("one".into(), "two".into()));
    assert!(!into.path().join("libs/l/.git").exists());
    let mut logins = BTreeSet::new();
    for asked in server.asked().iter().filter(|asked| asked.path.ends_with("/batch")) {
        logins.insert((asked.path.clone(), !asked.login.is_empty()));
    }
    let batch = |name: &str| format!("/{name}.git/info/lfs/objects/batch");
    assert_eq!(logins, [(batch("lib"), true), (batch("public"), false)].into());
}

/// Whoever can push chooses how long they are, and they take little room in Git.
#[tokio::test]
async fn endless_settings_in_the_code_are_refused() {
    let server = Server::start().await;
    let picture = server.keep("a picture");
    let long = "# nothing\n".repeat(7_000);
    // Git repeats the first line with each of the others.
    let repeated = format!("[a \"{}\"]\n{}", "x".repeat(20_000), "\tk = v\n".repeat(5_000));
    for config in [long, repeated] {
        let files = [ATTRIBUTES, ("a.png", &*picture), (".lfsconfig", &*config)];
        let message = server.refused(&server.commit("shop", &files, &[])).await;
        assert!(message.contains(".lfsconfig") && message.contains("too long"), "{message}");
    }
    let long = "# nothing\n".repeat(110_000);
    let repeated =
        format!("[submodule \"{}\"]\n{}", "x".repeat(100_000), "\tpath = v\n".repeat(5_000));
    for modules in [long, repeated] {
        let message =
            server.refused(&server.commit("shop", &[(".gitmodules", &modules)], &[])).await;
        assert!(message.contains(".gitmodules") && message.contains("too long"), "{message}");
    }
    assert!(server.asked().is_empty());
}

/// With a real server: PODNEST_TEST_LFS="<address, may hold a token> <commit> <file> <its SHA-256>".
#[tokio::test]
#[ignore = "needs a real repository"]
async fn a_real_repository() {
    allow_this_machine();
    let given = std::env::var("PODNEST_TEST_LFS").expect("PODNEST_TEST_LFS says which one");
    let parts: Vec<_> = given.split(' ').collect();
    let [url, commit, file, hash] = parts[..] else { panic!("four parts") };
    let into = tempfile::tempdir().unwrap();
    let got = fetch(&Secret::from(url), commit, into.path(), Reach::new(true), &[]).await.unwrap();
    println!("{:?}", got.notes);
    let content = fs::read(into.path().join(file)).unwrap();
    assert_eq!(hex::encode(Sha256::digest(content)), hash);
}
