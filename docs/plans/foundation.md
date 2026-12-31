# Foundation implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One app goes from a Git repository to a running container behind Caddy, with a rollback, on a base that a hundred threads can build on without touching each other's files.

**Architecture:** One Rust program, `podnest-server`, runs as `web` (HTTP, no Docker) and `engine` (Docker, no network port). They share a database that also holds the job queue. Every change passes through one function that checks the permission, makes the change, writes the audit record and saves how to undo it.

**Tech stack:** Rust 1.100 (edition 2024), axum 0.8, SeaORM 2, utoipa 6 with utoipa-axum 0.3, bollard 0.22, Caddy 2, BuildKit, Railpack, React 19, Vite 8, TypeScript 7.

**Spec:** [design.md](../design.md), with [data-model.md](../data-model.md), [api.md](../api.md) and [areas.md](../areas.md).

## Global constraints

- Everything works on SQLite and PostgreSQL. Every database test runs on both.
- `web` never gets the Docker socket. `engine` never opens a network port.
- No Redis, no telemetry, no paid features.
- Secrets are encrypted with AES-256-GCM and never appear in logs, audit records or API answers.
- `web`, `engine` and `caddy` together stay under 150 MB when idle.
- Reused code gets a row in `THIRD_PARTY.md`. Never open a Dokploy `/proprietary` folder.
- Look up a library's current docs before using it. The versions above were checked on 31 December 2026.

## Review focus

Things the spec implies that people will hit first. Each has a test in the task named.

1. An app that ignores `PORT`, or listens only on `127.0.0.1`: the deploy fails and says exactly that (Task 12).
2. Env values with line breaks, quotes, `$`, emoji or nothing at all: they reach the build and the app unchanged (Tasks 11 and 12).
3. Two pushes a second apart, or the same push delivered twice: the newest commit ends up live, and an older one never replaces it (Task 12).
4. App names with spaces, capitals, emoji or 200 letters, or the same name in two projects: each gets a valid, unique web address (Task 6).
5. Docker stopped or the disk full when `engine` starts: it keeps running, says what is wrong, and recovers by itself (Task 9).

## Order

Merge Tasks 1 to 3 first, as fast as possible: many threads wait for them. Then hand Tasks 7, 9, 10 and 11 to one thread each, because they need only Tasks 1 to 3. The main thread continues with 4, 5, 6 and 8, one after the other. The thread for Task 9 merges the `Host` interface first, because Task 11 uses it. Tasks 12 and 13 come last.

Get every task merged the moment it passes, and tell the coordinator its number. Each one lets other threads start: see "What starts when" in [areas.md](../areas.md). After a task is merged, do not change its interfaces without telling the coordinator.

---

### Task 1: Workspace, commands and automatic checks

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `Makefile`, `.gitignore`, `.github/workflows/check.yml`
- Create: `crates/{core,db,actions,api,engine,integrations,mcp}/src/lib.rs`, `crates/{server,cli}/src/main.rs`
- Modify: `CLAUDE.md` if a command differs from what it says
- Test: `crates/server/tests/version.rs`

**Interfaces:**
- Produces: crates named `podnest-<folder>`; programs `podnest-server` and `podnest`; the `make` commands in `CLAUDE.md`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn prints_its_version() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_podnest-server")).arg("--version").output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "podnest-server 0.1.0");
}
```

- [ ] **Step 2:** Run `cargo test -p podnest-server`. Expected: FAIL.
- [ ] **Step 3:** Create the workspace. `podnest-server` takes the subcommands `web`, `engine` and `admin` with clap; each prints "not built yet" and exits with 1.
- [ ] **Step 4:** Write the `Makefile`. `make check` runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `make test`, and the dashboard's type check and lint. `make quick` runs only the parts that need no compiling: `cargo fmt --check`, the dashboard's format check, and a check that a pull request does not touch the shared parts listed in `areas.md` unless its title starts with `[shared]`. `make test` starts one `postgres:17-alpine` container for the run and removes it afterwards.
- [ ] **Step 5:** `check.yml` runs `make quick` on every pull request, and `make check` and `make e2e` on branches named `batch/*`. A newer push cancels the older run of the same branch. Cache Cargo and npm downloads. Test minutes are limited while the repository is private.
- [ ] **Step 6:** Run `make check`. Expected: exit code 0.
- [ ] **Step 7:** Commit: `add workspace, commands and checks`.

### Task 2: Core types

**Files:**
- Create: `crates/core/src/{ids,time,error,secret,config,container}.rs`
- Test: in each file

**Interfaces:**
- Produces:

```rust
pub fn new_id(prefix: &str) -> String;                    // "prj_01jgz…", lower-case ULID
pub trait Clock: Send + Sync { fn now_ms(&self) -> i64; } // SystemClock, and TestClock with advance()
pub enum Error {
    Invalid { field: String, message: String }, SignedOut, Forbidden { permission: String },
    NotFound { what: String }, Conflict { message: String }, TooMany, NotBuiltYet, Internal(anyhow::Error),
}
impl Error { pub fn code(&self) -> &'static str; pub fn status(&self) -> u16; pub fn public_message(&self) -> String; }
pub type Result<T> = std::result::Result<T, Error>;
pub struct Secret(String);                                // expose(&self) -> &str
pub struct SecretBox;
impl SecretBox {
    pub fn load_or_create(path: &Path) -> Result<Self>;   // file mode 0600
    pub fn seal(&self, plain: &[u8], place: &str) -> Result<String>;  // place = "env_vars:env_01…"
    pub fn open(&self, sealed: &str, place: &str) -> Result<Vec<u8>>;
}
pub struct Config { pub data_dir: PathBuf, pub database_url: String, pub web_addr: SocketAddr, pub engine_socket: PathBuf, pub caddy_socket: PathBuf }
pub struct ContainerSpec { pub name: String, pub image: String, pub env: BTreeMap<String, Secret>, pub command: Option<Vec<String>>, pub environment_id: String, pub aliases: Vec<String>, pub mounts: Vec<Mount>, pub memory_mb: u64, pub cpu_milli: Option<u64>, pub labels: BTreeMap<String, String>, pub restart: bool }
pub struct Mount { pub source: String, pub target: String, pub read_only: bool }
pub struct LogLine { pub at_ms: i64, pub source: String, pub stream: Stream, pub text: String }    // Stream: Out, Err, Podnest
```

- Codes and statuses are the table in `api.md`. `Internal` is code `internal`, status 500, message "Something went wrong. The details are in Podnest's log."
- `Config::from_env()` reads `PODNEST_DATA_DIR` (default `/var/lib/podnest`), `PODNEST_DATABASE_URL` (default `sqlite://<data_dir>/podnest.db`), `PODNEST_WEB_ADDR` (`0.0.0.0:3000`), `PODNEST_ENGINE_SOCKET` (`/run/podnest/engine.sock`), `PODNEST_CADDY_SOCKET` (`/run/caddy/admin.sock`).

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn ids_sort_by_time() { let a = new_id("prj"); sleep(Duration::from_millis(2)); assert!(a < new_id("prj")); assert!(a.starts_with("prj_")); }
#[test] fn sealed_value_opens_only_in_its_place() {
    let b = SecretBox::load_or_create(&tmp("key")).unwrap();
    let s = b.seal(b"hunter2", "env_vars:env_1").unwrap();
    assert!(!s.contains("hunter2"));
    assert_eq!(b.open(&s, "env_vars:env_1").unwrap(), b"hunter2");
    assert!(b.open(&s, "env_vars:env_2").is_err());
}
#[test] fn the_same_value_seals_differently_each_time() { /* two seals of b"x" in one place are not equal */ }
#[test] fn secrets_do_not_print() { let s = Secret::from("hunter2"); assert_eq!(format!("{s:?}"), "***"); assert_eq!(serde_json::to_string(&s).unwrap(), "\"***\""); }
#[test] fn internal_errors_hide_their_cause() { assert!(!Error::Internal(anyhow!("password is hunter2")).public_message().contains("hunter2")); }
#[test] fn key_file_is_private() { /* mode & 0o777 == 0o600 */ }
```

- [ ] **Step 2:** Run `cargo test -p podnest-core`. Expected: FAIL, names not found.
- [ ] **Step 3:** Implement. The sealed format is `v1:` plus base64 of a random 12-byte nonce and the ciphertext. `place` is the additional authenticated data, so a value copied to another row cannot be opened.
- [ ] **Step 4:** Run it again. Expected: PASS.
- [ ] **Step 5:** Commit: `add core types`.

### Task 3: Tables on both databases

**Files:**
- Create: `crates/db/src/{lib,connect,testing}.rs`, `crates/db/src/migrations/m0001_base.rs`, `crates/db/src/entities/*.rs` (one per table)
- Test: `crates/db/tests/{structure,concurrency}.rs`

**Interfaces:**
- Consumes: `Config`, `Error`, `new_id`.
- Produces:

```rust
pub struct Db;
impl Db {
    pub async fn connect(url: &str) -> Result<Db>;        // also runs migrations
    pub fn read(&self) -> &DatabaseConnection;
    pub async fn begin_write(&self) -> Result<WriteTx>;   // WriteTx derefs to DatabaseTransaction; commit(self)
}
pub mod testing { pub async fn both<F, Fut>(test: F) where F: Fn(Db) -> Fut, Fut: Future<Output = ()>; }
```

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn every_table_in_the_data_model_exists() { both(|db| async move { for t in TABLES { assert!(has_table(&db, t).await, "{t}"); } }).await }
#[tokio::test] async fn starting_twice_changes_nothing() { /* connect twice to one url, second returns Ok */ }
#[tokio::test] async fn audit_records_cannot_be_changed_or_deleted() { /* insert one; UPDATE and DELETE both return Err; row unchanged */ }
#[tokio::test] async fn a_project_needs_a_real_team() { /* insert with team_id "team_none" returns Err */ }
#[tokio::test] async fn two_programs_write_at_once_without_errors() {
    // two Db values on one url, 500 write transactions each: read a row, then add 1 to it
    // both finish with 0 errors, and the value is 1000
}
```

`TABLES` is every table name in `data-model.md`.

- [ ] **Step 2:** Run `make test`. Expected: FAIL.
- [ ] **Step 3:** Write the migration and entities from `data-model.md`. Triggers refuse `UPDATE` and `DELETE` on `audit_events` in both databases. Index every foreign key, plus `jobs(state, run_at)`, `deploys(service_id, number)` and `audit_events(team_id, at)`.
- [ ] **Step 4:** `connect` sets SQLite to WAL, `synchronous=FULL`, foreign keys on and a 5-second wait for locks. `begin_write` takes SQLite's write lock at the start of the transaction. Taking it later is what causes "database is locked".
- [ ] **Step 5:** Run `make test`. Expected: PASS, each test listed once for SQLite and once for PostgreSQL.
- [ ] **Step 6:** Commit: `add tables for all areas`.

### Task 4: Job queue

**Files:**
- Create: `crates/db/src/queue.rs`
- Test: `crates/db/tests/queue.rs`

**Interfaces:**
- Consumes: `Db`, `WriteTx`, `Clock`.
- Produces:

```rust
pub enum JobKind { Deploy, Switch, Backup, Restore, Verify, Cron, Update, Check, Purge }
pub struct NewJob { pub kind: JobKind, pub payload: serde_json::Value, pub server_id: String, pub group_key: Option<String>, pub run_at_ms: i64 }
pub async fn enqueue(tx: &WriteTx, job: NewJob) -> Result<String>;
pub async fn claim(db: &Db, clock: &dyn Clock, worker: &str, server_id: &str, kind: JobKind, at_once: u32) -> Result<Option<Job>>;
pub async fn heartbeat(db: &Db, clock: &dyn Clock, job_id: &str, worker: &str) -> Result<bool>;  // false: canceled or taken over
pub async fn finish(db: &Db, clock: &dyn Clock, job_id: &str, worker: &str, error: Option<String>) -> Result<bool>;  // false: no longer this worker's job
pub async fn cancel_waiting(tx: &WriteTx, group_key: &str) -> Result<Vec<String>>;
pub async fn recover(db: &Db, clock: &dyn Clock, server_id: &str) -> Result<Recovered>;          // Recovered { again: Vec<String>, gave_up: Vec<String> }
```

- [ ] **Step 1: Write the failing tests** (each in `both`)

```rust
async fn two_workers_never_get_the_same_job()          // 20 jobs, 2 workers claiming at once: 20 different ids, none left
async fn only_so_many_run_at_once()                    // at_once 1: second claim is None until the first finishes
async fn one_group_runs_one_job_at_a_time()            // same group_key, at_once 5: second claim is None
async fn waiting_jobs_survive_a_restart()              // enqueue, drop Db, connect again, claim returns it
async fn an_interrupted_job_runs_again_once()          // claim, advance 31 s, recover: again == [id]; claim, advance 31 s, recover: gave_up == [id]
async fn a_slow_worker_learns_it_lost_the_job()        // after recover, heartbeat by the old worker is false
async fn a_job_for_later_waits()                       // run_at in 60 s: None now, Some after advance(60 s)
```

- [ ] **Step 2:** Run `make test`. Expected: FAIL.
- [ ] **Step 3:** Implement. `claim` adds 1 to `tries`. PostgreSQL uses `FOR UPDATE SKIP LOCKED`; SQLite relies on `begin_write`. A job counts as interrupted after 30 seconds without a heartbeat. Workers send one every 10 seconds.
- [ ] **Step 4:** Run `make test`. Expected: PASS.
- [ ] **Step 5:** Commit: `add job queue`.

### Task 5: One path for every change

**Files:**
- Create: `crates/actions/src/{lib,actor,permission,registry,run,plan,undo,audit}.rs`, `crates/actions/src/areas/projects/mod.rs` (create, rename, delete, restore)
- Test: `crates/actions/tests/run.rs`

**Interfaces:**
- Consumes: `Db`, `WriteTx`, `SecretBox`, `Clock`.
- Produces:

```rust
pub enum ActorKind { Person, ApiKey, Mcp, System }
pub struct Actor { pub kind: ActorKind, pub id: String, pub ip: Option<IpAddr> }
pub enum Risk { Safe, Risky }
pub struct Target { pub team_id: String, pub project_id: Option<String>, pub environment_id: Option<String>, pub kind: &'static str, pub id: Option<String> }
pub struct Change { pub before: Value, pub after: Value, pub warnings: Vec<String> }    // no secret values
pub enum Undo { Run { action: &'static str, args: Value, expects: Value }, Impossible { reason: String } }

#[async_trait]
pub trait Action: Serialize + DeserializeOwned + Send + Sync + 'static {
    const NAME: &'static str;            // "projects.rename"
    const PERMISSION: &'static str;      // "projects.update"
    const RISK: Risk;
    type Output: Serialize + Send;
    async fn target(&self, tx: &WriteTx) -> Result<Target>;
    async fn preview(&self, tx: &WriteTx) -> Result<Change>;                            // must not write
    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Self::Output, Undo)>;
}
pub enum Outcome<T> { Done { value: T, audit_event_id: String }, Waiting { plan_id: String, change: Change } }

pub struct Cx { pub db: Db, pub secrets: Arc<SecretBox>, pub clock: Arc<dyn Clock>, pub registry: Arc<Registry> }
pub async fn run<A: Action>(cx: &Cx, actor: &Actor, action: A) -> Result<Outcome<A::Output>>;
pub async fn preview<A: Action>(cx: &Cx, actor: &Actor, action: A) -> Result<Change>;
pub async fn approve(cx: &Cx, actor: &Actor, plan_id: &str) -> Result<Outcome<Value>>;
pub async fn undo(cx: &Cx, actor: &Actor, audit_event_id: &str) -> Result<Outcome<Value>>;
pub async fn record(tx: &WriteTx, actor: &Actor, event: &str, target: &Target, change: &Change) -> Result<String>;  // for sign-in and hooks
pub async fn first_broken_record(db: &Db) -> Result<Option<i64>>;
impl Registry { pub fn collect() -> Self; pub fn names(&self) -> Vec<&'static str>; }  // finds every action by itself
macro_rules! register_action { /* register_action!(RenameProject); next to the action */ }
```

- [ ] **Step 1: Write the failing tests** (each in `both`, using the project actions)

```rust
async fn a_change_and_its_record_are_saved_together()   // rename: name is new, one audit row with before.name and after.name
async fn a_failed_change_leaves_nothing()               // apply returns Err after writing: old name, no "done" record
async fn a_refused_change_is_recorded_and_not_made()    // Member renames: Err(Forbidden "projects.update"), old name, one record "refused"
async fn undo_puts_it_back_and_is_recorded_too()        // rename, undo: old name, two records
async fn undo_refuses_when_something_newer_changed_it() // rename a→b, rename b→c, undo the first: Err(Conflict), name is c
async fn undo_runs_once()                               // second undo of one record: Err(Conflict)
async fn deleting_moves_to_the_bin()                    // delete: deleted_at set, GET list is empty; undo: it is back with its services
async fn an_ai_needs_approval_for_risky_changes()       // Mcp + delete: Waiting, project still there; approve as Owner: gone
async fn approving_needs_the_permission_too()           // Member approves that plan: Err(Forbidden)
async fn a_plan_expires_after_a_day()                   // advance 24 h, approve: Err(Conflict)
async fn preview_writes_nothing()                       // all table counts equal before and after
async fn a_changed_record_is_noticed()                  // drop the trigger, edit row 2: first_broken_record == Some(2)
#[test] fn actions_are_found_by_themselves()            // names() has the project actions, no name appears twice
```

- [ ] **Step 2:** Run `make test`. Expected: FAIL.
- [ ] **Step 3:** Implement `run` as one write transaction: `target`, permission, `preview`, approval check, `apply`, `record`, `undo_steps`, commit. A refusal is recorded in its own transaction. `Mcp` with `Risky` saves a plan and returns `Waiting`, unless the setting `mcp.allowed_actions` lists the action.
- [ ] **Step 4:** `fingerprint` is SHA-256 of the previous fingerprint and the record's fields as JSON with sorted keys. On PostgreSQL, take a transaction-level advisory lock before reading the previous one, so two writers cannot use the same one.
- [ ] **Step 5:** `undo` runs the saved action by name through the registry. It first compares the item's current state with `expects`, and refuses if they differ.
- [ ] **Step 6:** Collect the folders in `src/areas/` with `automod` and register actions with `inventory`, so an area adds its own files and changes no shared one.
- [ ] **Step 7:** Run `make test`. Expected: PASS.
- [ ] **Step 8:** Commit: `add the shared action function`.

### Task 6: HTTP API for all stages, and first sign-in

**Files:**
- Create: `crates/api/src/{lib,state,answer,guard,engine_client}.rs`, `crates/api/src/routes/<area>/mod.rs` for each area in `areas.md`, `crates/core/src/slug.rs`
- Modify: `crates/server/src/main.rs` (the `web` mode)
- Test: `crates/api/tests/{guard,sign_in,projects}.rs`

**Interfaces:**
- Consumes: `run`, `preview`, `Registry`, `Cx`.
- Produces:

```rust
pub fn app(cx: Cx, engine: EngineClient) -> (axum::Router, utoipa::openapi::OpenApi);
impl Routes {                                              // the only way to add a route
    pub fn read(self, r: UtoipaMethodRouter<AppState>) -> Self;
    pub fn change<A: Action>(self, r: UtoipaMethodRouter<AppState>) -> Self;   // writes x-podnest-action
    pub fn planned(self, r: UtoipaMethodRouter<AppState>) -> Self;             // x-podnest-planned, answers 501
}
pub fn slug(name: &str, taken: impl Fn(&str) -> bool) -> String;               // 1 to 52 of [a-z0-9-]
```

- `EngineClient::new(socket)` has `wake()`, `health()` and `logs(container, since_ms)`. `wake()` never fails a request: if `engine` is down, the job waits in the database.
- `web` serves `GET /api/v1/openapi.json`. `make api` writes the same file to `dashboard/src/api/openapi.json`, and `make check` fails if it is out of date.

- [ ] **Step 1: Write the failing tests**

```rust
async fn every_change_goes_through_an_action()     // each non-GET route has x-podnest-action in Registry::names(), is planned, or is in EXEMPT
async fn every_route_in_the_plan_exists()          // each route in api.md's table is in the OpenAPI document
async fn a_planned_route_says_so()                 // 501, error.code == "not_built_yet"
async fn setup_works_once()                        // right token: 201 and signed in; again: 409; wrong token: 403
async fn wrong_passwords_are_limited()             // 10 wrong tries, then 429, even with the right password
async fn sign_in_does_not_tell_who_exists()        // unknown email and wrong password: same status and body
async fn another_site_cannot_send_changes()        // cookie with a foreign Origin header: 403
async fn a_member_cannot_delete_a_project()        // 403, message names "projects.delete"
async fn plan_true_changes_nothing()               // DELETE /projects/{id}?plan=true: 200 with the change, project still there
#[test] fn names_become_addresses() {
    assert_eq!(slug("My Shop!", |_| false), "my-shop");
    assert_eq!(slug("🎉🎉", |_| false), "app");
    assert_eq!(slug("My Shop", |s| s == "my-shop"), "my-shop-2");
    assert!(slug(&"a".repeat(200), |_| false).len() <= 52);
}
```

- [ ] **Step 2:** Run `cargo test -p podnest-api`. Expected: FAIL.
- [ ] **Step 3:** Write every route in `api.md` with its real types, `planned` unless this plan builds it. Built here: setup, sign-in, sign-out, me, projects, environments, services, env vars, deploys, audit and undo, plans, settings.
- [ ] **Step 4:** Passwords use Argon2id. The session cookie is `__Host-podnest_session`, `HttpOnly`, `Secure`, `SameSite=Lax`; only the token's hash is stored. The limit is 10 wrong tries in 15 minutes for one email or one address, kept in memory. `EXEMPT` holds setup, sign-in, sign-out and `/hooks/*`, each calling `record`.
- [ ] **Step 5:** Run `make check`. Expected: PASS.
- [ ] **Step 6:** Commit: `add the API for all stages`.

### Task 7: Integration interfaces, one example each

**Files:**
- Create: `crates/integrations/src/lib.rs`, `crates/integrations/src/<kind>/mod.rs` and one example file per kind
- Test: `crates/integrations/tests/providers.rs`, and a test in each example file

**Interfaces:**
- Consumes: `Secret`, `ContainerSpec`, `Error`.
- Produces:

```rust
pub enum Label { Stable, Experimental }
pub struct Field { pub id: &'static str, pub name: &'static str, pub help: &'static str, pub secret: bool, pub required: bool }
pub struct Provider<T: ?Sized + 'static> { pub id: &'static str, pub name: &'static str, pub label: Label, pub fields: &'static [Field], pub open: fn(Settings) -> Result<Box<T>> }
pub type Settings = BTreeMap<String, Secret>;
pub fn all() -> Vec<ProviderInfo>;                         // what GET /providers returns
```

| Folder | Trait | Methods (all `async`, all return `Result`) | Example |
|---|---|---|---|
| `notifications` | `Notifier` | `send(&Notice)` | `webhook` |
| `dns` | `DnsProvider` | `zones() -> Vec<Zone>`, `put(&Zone, &Record)`, `remove(&Zone, &Record)` | `cloudflare` |
| `secret_stores` | `SecretStore` | `read(path: &str) -> Secret` | `vault` |
| `log_sinks` | `LogSink` | `send(&[LogLine])` | `loki` |
| `databases` | `DatabaseEngine` | not async: `supports_tls() -> bool`, `container(&DbSpec) -> Result<ContainerSpec>`, `ready() / dump() / restore() / check() / set_password() -> Vec<String>`, `url(&DbSpec) -> Secret` | `postgres` |
| `git` | `GitHost` | `repos()`, `branches(repo)`, `clone_url(repo) -> Secret`, `read_hook(headers, body) -> Option<Push>`, `report(&CommitStatus)` | `plain` (any Git address) |
| `backup_stores` | `BackupStore` | `put(name, stream) -> u64`, `get(name) -> stream`, `remove(name)`, `list() -> Vec<StoredFile>` | `local` |
| `clouds` | `CloudProvider` | `options() -> CloudOptions`, `create(&NewServer) -> CloudServer`, `state(id) -> CloudServer`, `remove(id)` | `hetzner` |
| `sign_in` | `SignInProvider` | `start(redirect) -> SignInStart`, `finish(&Callback) -> Profile` | `oidc` |

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn every_provider_is_well_formed()      // ids unique within a kind, match [a-z0-9_]+; name and every help text not empty
#[test] fn secret_fields_are_marked()           // any field id containing token, password, secret or key has secret == true
#[tokio::test] async fn <example>_works_against_a_stand_in()  // one per example: right path, headers and body reach a local HTTP server
#[tokio::test] async fn <example>_explains_a_refusal()        // stand-in answers 401: the error names the provider, not the token
```

- [ ] **Step 2:** Run `cargo test -p podnest-integrations`. Expected: FAIL.
- [ ] **Step 3:** Implement. Collect files with `automod` and register providers with `inventory`, so adding one means adding one file and changing no shared file. Examples are labelled `Experimental`, except `local`, `plain` and `postgres`.
- [ ] **Step 4:** Run it again. Expected: PASS.
- [ ] **Step 5:** Commit: `add integration interfaces`.

### Task 8: Dashboard shell

**Files:**
- Create: `dashboard/` (Vite app), `dashboard/src/api/client.ts`, `dashboard/src/areas/<area>/index.tsx` for each area in `areas.md`, `dashboard/src/ui/`
- Modify: `crates/server` to embed `dashboard/dist`
- Test: `dashboard/src/areas/areas.test.ts`, `tests/e2e/dashboard.spec.ts`

**Interfaces:**
- Consumes: `dashboard/src/api/openapi.json`.
- Produces: `api` (typed client from openapi-fetch); each area exports `area: { path: string; title: string; nav: "main" | "settings" | "none"; Component: React.ComponentType }`, collected with `import.meta.glob`, so areas never edit a shared list.

- [ ] **Step 1: Write the failing tests:** every folder in `src/areas` exports a valid `area` and no two share a path; in a real browser, a new owner sets up, signs in, creates the project "My Shop" and sees it in the list; a screen whose route is not built shows "Planned" and no error; reloading `/projects` works.
- [ ] **Step 2:** Run `make test`. Expected: FAIL.
- [ ] **Step 3:** Build setup, sign-in, the frame with navigation, and the project list. Plain styling only: the look comes from thread E and the owner.
- [ ] **Step 4:** Run `make check` and `make e2e`. Expected: PASS.
- [ ] **Step 5:** Commit: `add dashboard shell`.

### Task 9: Docker

**Files:**
- Create: `crates/engine/src/host/{mod,local}.rs`, `crates/engine/src/{network,start}.rs`
- Modify: `crates/server/src/main.rs` (the `engine` mode)
- Test: `crates/engine/tests/host.rs` (needs Docker)

**Interfaces:**
- Consumes: `ContainerSpec`, `Db`, `recover`.
- Produces:

```rust
#[async_trait]
pub trait Host: Send + Sync {
    async fn ensure_network(&self, environment_id: &str, subnet: &str) -> Result<()>;
    async fn start(&self, spec: &ContainerSpec) -> Result<String>;             // refuses names and aliases with a dot
    async fn stop(&self, id: &str, grace: Duration) -> Result<()>;
    async fn remove(&self, id: &str) -> Result<()>;
    async fn state(&self, id: &str) -> Result<Option<ContainerState>>;
    async fn list(&self) -> Result<Vec<ContainerState>>;                       // only containers labelled dev.podnest.managed
    async fn logs(&self, id: &str, since_ms: i64, follow: bool) -> Result<BoxStream<'static, Result<LogLine>>>;
    async fn exec(&self, id: &str, command: &[String]) -> Result<ExecOutput>;
    async fn load_image(&self, tar: BoxRead) -> Result<String>;
    async fn remove_image(&self, image: &str) -> Result<()>;
    async fn disk(&self) -> Result<DiskSpace>;
}
pub type BoxRead = Pin<Box<dyn AsyncRead + Send>>;
pub struct ContainerState { pub id: String, pub name: String, pub running: bool, pub exit_code: Option<i64>, pub restarts: u32, pub out_of_memory: bool, pub labels: BTreeMap<String, String> }
pub struct ExecOutput { pub exit_code: i64, pub out: Vec<u8>, pub err: Vec<u8> }
pub struct DiskSpace { pub total_bytes: u64, pub free_bytes: u64 }
pub struct LocalHost;                                                          // bollard
pub fn next_subnet(taken: &[String]) -> Result<String>;                        // a /26 from 10.211.0.0/16
```

- [ ] **Step 1: Write the failing tests**

```rust
async fn environments_cannot_reach_each_other()   // from A: B's address and name both fail; A's own neighbour answers
async fn apps_cannot_reach_podnest()              // web's port and engine's socket cannot be opened from inside an app container
async fn forty_environments_fit()                 // 40 networks exist at once, with different ranges
async fn containers_run_without_extra_rights()    // no-new-privileges set, not privileged, Docker socket not mounted, memory limit as asked
async fn logs_are_limited()                       // max-size 10m, max-file 3
async fn engine_waits_for_docker()                // start with no Docker: process stays up, /health says "docker_unreachable"; start Docker: "ok" within 10 s
async fn engine_survives_a_full_disk()            // DiskSpace below 2 GB: builds refused with a clear reason, health says "disk_full"
```

- [ ] **Step 2:** Run `cargo test -p podnest-engine --test host`. Expected: FAIL.
- [ ] **Step 3:** Implement. `engine` serves HTTP on its Unix socket: `GET /health`, `GET /containers/{id}/logs`, `POST /wake` (look for jobs now). It also looks for jobs every 3 seconds.
- [ ] **Step 4:** Run it again. Expected: PASS.
- [ ] **Step 5:** Commit: `add Docker host`.

### Task 10: Routing with Caddy

**Files:**
- Create: `crates/engine/src/routes/{mod,caddy}.rs`, `crates/engine/src/routes/config.rs`. The starting config is `install/server/caddy.json`, from the installer thread
- Test: `crates/engine/tests/routes.rs` (needs Docker)

**Interfaces:**
- Produces:

```rust
pub struct Site { pub host: String, pub to: SiteTarget, pub headers: BTreeMap<String, String> }
pub enum SiteTarget { App { environment_id: String, container: String, port: u16 }, Dashboard, Redirect(String), Page(StaticPage) }
pub enum Tls { Public { email: Option<String> }, Internal, Off }
impl Caddy {
    pub fn new(socket: PathBuf) -> Self;
    pub async fn apply(&self, sites: &[Site], tls: &Tls) -> Result<()>;        // replaces the whole config through POST /load
    pub async fn join(&self, environment_id: &str) -> Result<()>;
}
```

- [ ] **Step 1: Write the failing tests**

```rust
async fn switching_drops_no_request()             // 50 requests a second for 10 s, 5 switches: 0 failures, both versions seen
async fn a_long_request_survives_a_switch()       // a 5-second answer started before the switch completes
async fn a_bad_config_keeps_the_old_one()         // apply returns Err, the old site still answers
async fn routes_survive_a_caddy_restart()         // restart the container: the site answers without engine running
async fn joining_a_network_drops_no_request()     // 20 joins while traffic runs: 0 failures
async fn unknown_hosts_get_a_plain_404()
async fn apps_cannot_reach_caddys_admin()         // no port and no socket for it inside an app container
```

- [ ] **Step 2:** Run `cargo test -p podnest-engine --test routes`. Expected: FAIL.
- [ ] **Step 3:** Implement. Caddy runs with `--resume`, its admin API on the Unix socket only, and a 30-second grace period. Send WebSocket and streaming answers through without buffering.
- [ ] **Step 4:** Run it again. Expected: PASS.
- [ ] **Step 5:** Commit: `add routing`.

### Task 11: Builds

**Files:**
- Create: `crates/engine/src/build/{mod,source,buildkit,railpack,dockerfile,static_site}.rs`
- Test: `crates/engine/tests/build.rs` (needs Docker), with tiny apps in `crates/engine/tests/apps/`

**Interfaces:**
- Consumes: `Host::load_image`.
- Produces:

```rust
pub enum Method { Auto, Dockerfile { path: String }, Static { dir: String }, Railpack }
pub struct BuildRequest { pub source: PathBuf, pub root_dir: String, pub method: Method, pub env: BTreeMap<String, Secret>, pub image: String, pub memory_mb: u64 }
pub struct Built { pub image_id: String, pub port: Option<u16>, pub size_bytes: u64 }
pub type LogSender = tokio::sync::mpsc::Sender<LogLine>;
pub async fn fetch(url: &Secret, commit: &str, into: &Path) -> Result<()>;
pub async fn build(host: &dyn Host, req: &BuildRequest, log: LogSender, stop: CancellationToken) -> Result<Built>;
```

- [ ] **Step 1: Write the failing tests**

```rust
async fn builds_a_dockerfile()                    // image runs and answers "hello"
async fn builds_node_without_a_dockerfile()       // Method::Auto picks Railpack; image runs and answers
async fn build_values_arrive_unchanged()          // values: "a\nb", "it's \"$HOME\"", "🎉", "": a build step writes them out, byte for byte equal
async fn secrets_are_not_in_the_image()           // the exported image and its history do not contain the value
async fn a_stopped_build_stops()                  // canceled within 5 s, no build process left
async fn too_little_memory_says_so()              // 64 MB: Err names the memory limit; a site running beside it keeps answering
async fn buildkit_sleeps_when_idle()              // container stopped 60 s after the last build
async fn a_missing_commit_says_so()               // Err names the commit, not the address with its token
```

- [ ] **Step 2:** Run `cargo test -p podnest-engine --test build`. Expected: FAIL.
- [ ] **Step 3:** Implement with `buildctl` against a `moby/buildkit` container. Railpack: run `railpack prepare` with one `--env` per variable, then build with its frontend image, pinned to the same version as the `railpack` program. Pass values with `--secret`, never as build arguments. Remove the token from every log line.
- [ ] **Step 4:** Run it again. Expected: PASS.
- [ ] **Step 5:** Commit: `add builds`.

### Task 12: Deploy, switch, roll back, repair

**Files:**
- Create: `crates/engine/src/deploy/{mod,check,switch,rollback,sleep}.rs`, `crates/engine/src/repair.rs`, `crates/engine/src/work.rs`, `crates/actions/src/areas/{services,env_vars,deploys}/mod.rs`
- Test: `crates/engine/tests/{deploy,repair}.rs` (needs Docker)

**Interfaces:**
- Consumes: everything above.
- Produces:

```rust
pub struct Engine { pub cx: Cx, pub host: Arc<dyn Host>, pub caddy: Caddy, pub worker: String }
pub async fn deploy(engine: &Engine, deploy_id: &str, stop: CancellationToken) -> Result<DeployState>;
pub async fn switch_to(engine: &Engine, service_id: &str, deploy_id: &str) -> Result<()>;   // saves live_deploy_id, then changes routes
pub async fn rollback(engine: &Engine, service_id: &str, deploy_id: &str) -> Result<()>;
pub async fn repair(engine: &Engine) -> Result<RepairReport>;                               // on start and every 60 s; the database is right
// work.rs: who handles which job. Registered with inventory next to the handler, so no shared list exists.
pub struct Handler { pub kind: JobKind, pub name: &'static str, pub run: fn(Arc<Engine>, Job, CancellationToken) -> BoxFuture<'static, Result<()>> }
pub struct Every { pub name: &'static str, pub seconds: u64, pub run: fn(Arc<Engine>) -> BoxFuture<'static, Result<()>> }   // repeated small checks
```

- [ ] **Step 1: Write the failing tests**

```rust
async fn a_good_app_goes_live()                       // queued → building → starting → checking → ready, and it is live
async fn a_broken_app_never_goes_live()               // crashes; never opens a port; answers 500: each "failed", old version still answers
async fn ignoring_port_is_explained()                 // app on 9999: reason says it listens on 9999 and PORT was 8080
async fn listening_only_on_localhost_is_explained()   // reason says to listen on 0.0.0.0
async fn app_values_arrive_unchanged()                // same four values as in Task 11, read back over HTTP
async fn the_newest_push_wins()                       // two pushes 1 s apart, first builds slower: second is live, first never becomes live after it
async fn the_same_push_twice_deploys_once()
async fn rollback_does_not_build()                    // live within 15 s, no build log lines, that version's env values
async fn pushes_wait_after_a_rollback()               // new deploy becomes ready, not live; after resume it is live
async fn an_interrupted_build_runs_again()            // kill engine while building, start it: the deploy becomes ready by itself
async fn an_interrupted_switch_is_finished()          // stop between saving and routing; repair: visitors get what the database says
async fn a_deleted_container_comes_back()             // remove the live container by hand; repair: site answers
async fn old_versions_sleep()                         // 30 s after a switch, the old container is stopped and its image kept
#[test] fn each_job_has_one_handler()                 // no two handlers share kind and name; a job picks its handler by payload["handler"]
```

- [ ] **Step 2:** Run `cargo test -p podnest-engine`. Expected: FAIL.
- [ ] **Step 3:** Implement the steps in the design's "How a deploy works" with its times: 60 seconds for the check, 30 seconds for the old version to finish. `PORT` is 8080 unless the service or image sets one. Before switching, compare deploy numbers inside the write transaction, so an older one cannot win. To find the port an app listens on, run a small helper container in its network namespace, because many images have no shell.
- [ ] **Step 4:** Run it again. Expected: PASS.
- [ ] **Step 5:** Commit: `add deploys and rollback`.

### Task 13: The whole thing, and the handover

**Files:**
- Create: `tests/e2e/first_deploy.rs`, `docs/handover.md`
- Modify: `CLAUDE.md`, `docs/areas.md` where the code differs from them

**Interfaces:**
- Consumes: the real programs `podnest-server web` and `podnest-server engine`, Caddy and Docker. Nothing is faked.

- [ ] **Step 1: Write the failing test,** run once on SQLite and once on PostgreSQL:

```rust
async fn from_git_to_live_and_back() {
    // 1. set up the owner over HTTP, sign in, create project "My Shop" and an app from a local Git repository
    // 2. set the secret SHOP_KEY=hunter2, deploy: https://my-shop.apps.test answers "version one"
    // 3. commit "version two" and deploy, with 50 requests a second running: 0 failures, ends on "version two"
    // 4. roll back: "version one" within 15 s and no build
    // 5. kill web and engine: the site still answers
    // 6. start them again: state is unchanged
    // 7. audit records exist for each change above, first_broken_record is None, and "hunter2" is in no record, log line or API answer
}
```

- [ ] **Step 2:** Run `make e2e`. Expected: FAIL.
- [ ] **Step 3:** Fix what it finds, in the task's own files.
- [ ] **Step 4:** Run `make check && make e2e`. Expected: exit code 0.
- [ ] **Step 5:** Measure `web`, `engine` and `caddy` after 10 idle minutes and write the numbers in `docs/handover.md`. Expected: under 150 MB together.
- [ ] **Step 6:** In `docs/handover.md`, list anything an area would still have to guess, and what is not finished.
- [ ] **Step 7:** Commit: `add first full deploy test`. Tell the coordinator that Foundation is merged.
