//! Looks for known holes in the images that apps run from, with Trivy.
//!
//! The scanner reads an image in a container without network, so nothing about the apps can leave
//! the server. Only the list of known holes is downloaded, in a run of its own that sees no app.
//! The list takes 2 GB of disk. It stays only while deploys are checked too, which is off unless the
//! owner switches it on.
//!
//! Java libraries (`.jar`) are not checked. They would need a second list of 1 GB.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, LazyLock},
    time::Duration,
};

use podnest_actions::areas::server_safety::{
    self as area, Hole, ImageReport, MOST_LISTED, ScanImages, ScannedApp, Severity,
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::services,
    queue::JobKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use tokio::sync::{Mutex, OwnedMutexGuard};

use crate::{
    Engine,
    commands::run_of,
    deploy::SERVICE,
    host::{AS_FAST_AS_THE_DISK, Apart, ExecOutput, FILES, Files, Host, KEPT, KILLED},
    work::Handler,
};

/// Trivy 0.77.0, by its content and not by its name: in March 2026 somebody replaced published
/// versions with bad ones (CVE-2026-33634). Docker Hub and ghcr.io had the same content for it.
pub const SCANNER: &str = "docker.io/aquasec/trivy@sha256:\
                           6c905f47039ccead7e05e9c452b9a880e02d5a410d7eb6b70fa71fd9f7f54a36";
/// Of the container and of the volume with the list.
const NAME: &str = "podnest-image-scan";
/// The scanner and its list, with room for the download.
const NEEDED_BYTES: u64 = 5 * 1024 * 1024 * 1024;
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(15 * 60);
/// Others wait for their turn meanwhile, so one slow image must not take long.
const LOOK_LIMIT: Duration = Duration::from_secs(3 * 60);
const MEMORY_MB: u32 = 512;
/// Neither says anything about this server to the makers of the scanner.
const QUIET: [&str; 4] =
    ["--disable-telemetry", "--skip-version-check", "--no-progress", "--cache-dir"];
/// One line for each kind of program that it knows, and one for each hole.
const TEMPLATE: &str = r#"{{range .}}{{printf "part\t%s\n" .Type}}{{range .Vulnerabilities}}{{printf "%s\t%s\t%s\t%s\t%s\n" .Severity .VulnerabilityID .PkgName .InstalledVersion .FixedVersion}}{{end}}{{end}}"#;

/// Of one app, over all its images. No honest one comes near it.
const MOST_HOLES: usize = 20_000;

/// How many holes a refused deploy names.
const MOST_NAMED: usize = 5;

type Turns = HashMap<String, Arc<Mutex<()>>>;
static TURNS: LazyLock<Mutex<Turns>> = LazyLock::new(Mutex::default);

/// The container and the list of a server have one name each, so only one program runs at a time
/// there. Who waits gets its turn in order, also between two apps of a scan.
pub(crate) async fn turn(server_id: &str) -> OwnedMutexGuard<()> {
    let turn = TURNS.lock().await.entry(server_id.to_owned()).or_default().clone();
    turn.lock_owned().await
}

/// The scanner on one server.
pub struct Scanner<'a> {
    pub host: &'a dyn Host,
    /// `SCANNER`, except in tests.
    pub image: &'a str,
}

impl Scanner<'_> {
    async fn run(&self, command: &[&str], files: Option<Files>) -> Result<ExecOutput> {
        let looks = files.is_some();
        let limit = if looks { LOOK_LIMIT } else { DOWNLOAD_LIMIT };
        let start: &[&str] = match files {
            Some(_) => &[],
            None => &[&AS_FAST_AS_THE_DISK[..], &["trivy"]].concat(),
        };
        let command = command.iter().chain(&QUIET).chain(&[KEPT]);
        let apart = Apart {
            name: NAME.to_owned(),
            image: self.image.to_owned(),
            start: start.iter().map(|&word| word.to_owned()).collect(),
            command: command.map(|&word| word.to_owned()).collect(),
            volume: NAME.to_owned(),
            files,
            memory_mb: MEMORY_MB,
            limit,
        };
        let output = self.host.run_apart(&apart).await?;
        if output.exit_code == KILLED {
            tracing::warn!("the scanner was killed: {}", String::from_utf8_lossy(&output.err));
            let why = if looks {
                "The image of this app may be too large for a check."
            } else {
                "Free some memory and try again."
            };
            return Err(Error::conflict(format!(
                "The server ended the scanner, most likely because it ran out of memory. It gets \
                 at most {MEMORY_MB} MB. {why}"
            )));
        }
        Ok(output)
    }

    /// Downloads the newest list of known holes.
    pub async fn prepare(&self) -> Result<()> {
        if self.host.disk().await?.free_bytes < NEEDED_BYTES {
            return Err(Error::conflict(
                "A scan needs 5 GB of free disk for a few minutes. Free some space and try again.",
            ));
        }
        self.host.pull_image(self.image).await?;
        let output = self.run(&["image", "--download-db-only"], None).await?;
        if output.exit_code == 0 {
            return Ok(());
        }
        tracing::warn!("no list of known holes: {}", String::from_utf8_lossy(&output.err));
        Err(Error::conflict(
            "The list of known holes could not be downloaded from mirror.gcr.io. Try again later.",
        ))
    }

    /// What is known about an image.
    pub async fn look(&self, files: Files) -> Result<ScannedApp> {
        let mut holes = Holes::default();
        self.holes(files, &mut holes).await?;
        Ok(holes.sum_up())
    }

    /// The same with every hole, not only the worst. Adds them to those of the app's other images.
    pub async fn holes(&self, files: Files, found: &mut Holes) -> Result<()> {
        let command = [
            "rootfs",
            FILES,
            "--scanners=vuln",
            "--offline-scan",
            "--skip-db-update",
            "--skip-java-db-update",
            "--skip-files=**/*.jar",
            "--skip-files=**/*.war",
            "--skip-files=**/*.ear",
            "--skip-files=**/*.par",
            "--cache-backend=memory",
            "--format=template",
            "--template",
            TEMPLATE,
        ];
        let output = self.run(&command, Some(files)).await?;
        if output.exit_code != 0 {
            tracing::warn!("no scan: {}", String::from_utf8_lossy(&output.err));
            return Err(Error::conflict("The scanner could not read the image of this app."));
        }
        found.read(&String::from_utf8_lossy(&output.out));
        Ok(())
    }

    pub async fn clean_up(&self) -> Result<()> {
        self.host.remove(NAME).await?;
        self.host.remove_volume(NAME).await?;
        self.host.remove_image(self.image).await
    }
}

/// Every known hole in one image, or in all images of one service.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Holes {
    /// Whether the scanner found any programs it knows.
    pub known: bool,
    pub all: HashSet<Hole>,
    /// More than Podnest keeps, so the rest is not in `all`.
    pub too_many: bool,
}

impl Holes {
    /// The names in it come from the image, so an app can only spoil what is said about itself.
    fn read(&mut self, output: &str) {
        for line in output.lines() {
            if self.too_many {
                return;
            }
            let parts: Vec<_> = line.split('\t').collect();
            match parts[..] {
                ["part", _] => self.known = true,
                [severity, id, program, version, fixed_in] => {
                    let short = |text: &str| text.chars().take(100).collect::<String>();
                    let severity = match severity {
                        "CRITICAL" => Severity::Critical,
                        "HIGH" => Severity::High,
                        "MEDIUM" => Severity::Medium,
                        "LOW" => Severity::Low,
                        _ => Severity::Unknown,
                    };
                    // The same program is often in an image more than once.
                    self.all.insert(Hole {
                        severity,
                        id: short(id),
                        program: short(program),
                        version: short(version),
                        fixed_in: Some(short(fixed_in)).filter(|version| !version.is_empty()),
                    });
                    self.too_many = self.all.len() > MOST_HOLES;
                }
                _ => {}
            }
        }
    }

    pub fn problem(&self) -> Option<String> {
        self.too_many.then(|| {
            format!("It has more than {MOST_HOLES} known holes, which is too many for a check.")
        })
    }

    pub fn sum_up(self) -> ScannedApp {
        if let Some(problem) = self.problem() {
            return ScannedApp { known: self.known, problem: Some(problem), ..Default::default() };
        }
        let mut app = ScannedApp { known: self.known, ..Default::default() };
        for hole in &self.all {
            *match hole.severity {
                Severity::Critical => &mut app.critical,
                Severity::High => &mut app.high,
                Severity::Medium => &mut app.medium,
                Severity::Low | Severity::Unknown => &mut app.other,
            } += 1;
            app.fixable += u32::from(hole.fixed_in.is_some());
        }
        app.worst = self.all.into_iter().collect();
        app.worst.sort_by(|a, b| {
            let order = |hole: &Hole| (hole.severity, hole.fixed_in.is_none());
            order(a).cmp(&order(b)).then_with(|| a.cmp(b))
        });
        app.worst.truncate(MOST_LISTED);
        app
    }
}

/// The running apps and databases of a server, each with one of its containers.
async fn running(engine: &Engine, host: &dyn Host, server_id: &str) -> Result<Vec<Running>> {
    let mut containers = BTreeMap::new();
    let up = host.list().await?.into_iter().filter(|container| container.running);
    // Somebody's command is gone soon, and it runs the same image.
    for container in up.filter(|container| run_of(container).is_none()) {
        if let Some(service) = container.labels.get(SERVICE) {
            containers.insert(service.clone(), container.id);
        }
    }
    let rows = services::Entity::find()
        .filter(services::Column::ServerId.eq(server_id))
        .filter(services::Column::Id.is_in(containers.keys()))
        .all(engine.cx.db.read())
        .await?;
    let row = |row: services::Model| {
        let container = containers.remove(&row.id)?;
        Some(Running { service_id: row.id, name: row.name, container })
    };
    let mut running: Vec<_> = rows.into_iter().filter_map(row).collect();
    running.sort_by(|a, b| (&a.name, &a.service_id).cmp(&(&b.name, &b.service_id)));
    Ok(running)
}

struct Running {
    service_id: String,
    name: String,
    container: String,
}

async fn scan(engine: &Engine, scanner: &Scanner<'_>, server_id: &str) -> Result<()> {
    let running = running(engine, scanner.host, server_id).await?;
    if !running.is_empty() {
        let _turn = turn(server_id).await;
        scanner.prepare().await?;
    }
    let mut apps = Vec::new();
    for Running { service_id, name, container } in running {
        let _turn = turn(server_id).await;
        let found = scanner.look(Files::OfContainer(container)).await.unwrap_or_else(|error| {
            ScannedApp { problem: Some(error.public_message()), ..Default::default() }
        });
        apps.push(ScannedApp { service_id, name, ..found });
    }
    let report = ImageReport { at: engine.cx.clock.now_ms(), apps };
    let tx = engine.cx.db.begin_write().await?;
    area::save_images(&tx, server_id, &report).await?;
    tx.commit().await?;
    Ok(())
}

inventory::submit! {
    Handler {
        kind: JobKind::Check,
        name: <ScanImages as podnest_actions::Action>::NAME,
        run: |engine, job, stop| Box::pin(async move {
            let host = engine.host(&job.server_id).await?;
            scan_with(&engine, &*host, SCANNER, &job.server_id, stop.cancelled()).await
        }),
    }
}

/// Scans. The scanner and its list stay only if the next deploy needs them.
#[doc(hidden)]
pub async fn scan_with(
    engine: &Engine,
    host: &dyn Host,
    image: &str,
    server_id: &str,
    stopped: impl Future<Output = ()>,
) -> Result<()> {
    let scanner = Scanner { host, image };
    let result = tokio::select! {
        () = stopped => Err(Error::conflict("It was stopped.")),
        result = scan(engine, &scanner, server_id) => result,
    };
    leave(engine, &scanner, server_id).await?;
    result
}

/// Removes the scanner and its list after a scan, unless the next deploy needs them.
pub(crate) async fn leave(engine: &Engine, scanner: &Scanner<'_>, server_id: &str) -> Result<()> {
    let _turn = turn(server_id).await;
    if !area::blocks_deploys(engine.cx.db.read()).await?
        && let Err(error) = scanner.clean_up().await
    {
        tracing::warn!("something of an image scan is left: {error}");
    }
    Ok(())
}

/// Whether a new version may start, asked before anything of it runs. `image` is the name that
/// Podnest gave it. An error is for the person who deploys. A text is for the log, when the scan
/// itself did not work: that never holds a deploy back.
///
/// Costs nothing unless the owner of the install switched it on.
pub async fn allow(
    engine: &Engine,
    host: &dyn Host,
    server_id: &str,
    image: &str,
) -> Result<Option<String>> {
    if !area::blocks_deploys(engine.cx.db.read()).await? {
        return Ok(None);
    }
    let scanner = engine.scanner.get().map_or(SCANNER, String::as_str);
    allow_with(host, scanner, server_id, image).await
}

#[doc(hidden)]
pub async fn allow_with(
    host: &dyn Host,
    scanner: &str,
    server_id: &str,
    image: &str,
) -> Result<Option<String>> {
    let _turn = turn(server_id).await;
    let scanner = Scanner { host, image: scanner };
    let found = async {
        scanner.prepare().await?;
        scanner.look(Files::OfImage(image.to_owned())).await
    };
    match found.await {
        Ok(app) => refuse_risky(&app),
        Err(error) => Ok(Some(format!(
            "The image was not checked for known holes: {}",
            error.public_message()
        ))),
    }
}

/// Only for holes that somebody can close now. Otherwise nothing could be deployed for weeks. An
/// image with too many to read is refused as well, or that would be a way around this check.
fn refuse_risky(app: &ScannedApp) -> Result<Option<String>> {
    if let Some(problem) = &app.problem {
        return Err(Error::conflict(format!(
            "This version was not started, because its image could not be checked. {problem} An \
             owner can switch this check off under Server safety."
        )));
    }
    if !app.known {
        let text = "The scanner knows none of the programs in this image, so it cannot tell \
                    whether they have known holes.";
        return Ok(Some(text.to_owned()));
    }
    let risky = app.worst.iter().filter(|hole| hole.severity == Severity::Critical);
    let risky = risky.filter_map(|hole| {
        let fixed_in = hole.fixed_in.as_ref()?;
        Some(format!("{} {} ({}, closed in {fixed_in})", hole.program, hole.version, hole.id))
    });
    let risky: Vec<_> = risky.take(MOST_NAMED).collect();
    if risky.is_empty() {
        return Ok(None);
    }
    Err(Error::conflict(format!(
        "This version was not started, because its image has critical holes that newer versions \
         close: {}. Update these, or the base image, and deploy again. An owner can switch this \
         check off under Server safety.",
        risky.join("; ")
    )))
}

#[cfg(test)]
mod tests {
    use tokio::time::timeout;

    use super::*;

    fn sum_up(output: &str) -> ScannedApp {
        let mut holes = Holes::default();
        holes.read(output);
        holes.sum_up()
    }

    #[test]
    fn an_app_with_too_many_holes_is_not_kept_in_memory() {
        let lines = |of: std::ops::Range<usize>| {
            of.map(|n| format!("CRITICAL\tCVE-{n}\tzlib\t1\t2\n")).collect::<String>()
        };
        let mut holes = Holes::default();
        holes.read(&lines(0..MOST_HOLES));
        assert!(!holes.too_many);
        // The limit is for all images of an app together, and the same holes again are no news.
        holes.read(&lines(0..10));
        assert!(!holes.too_many);
        holes.read(&lines(MOST_HOLES..3 * MOST_HOLES));
        assert!(holes.too_many);
        assert_eq!(holes.all.len(), MOST_HOLES + 1);
        let app = holes.sum_up();
        assert!(app.problem.as_ref().unwrap().contains("too many"));
        assert!(app.worst.is_empty());
        assert!(refuse_risky(&app).is_err());
    }

    #[test]
    fn holes_are_counted_once_and_the_worst_come_first() {
        let app = sum_up(
            "part\tdebian\n\
             LOW\tCVE-1\tapt\t3.0\t\n\
             CRITICAL\tCVE-2\tzlib\t1.3\t\n\
             part\tgobinary\n\
             CRITICAL\tCVE-3\tstdlib\tv1.20\t1.21, 1.22\n\
             CRITICAL\tCVE-3\tstdlib\tv1.20\t1.21, 1.22\n\
             UNKNOWN\tCVE-4\tbash\t5\t6\n",
        );
        assert!(app.known);
        assert_eq!((app.critical, app.high, app.medium, app.other, app.fixable), (2, 0, 0, 2, 2));
        let ids: Vec<_> = app.worst.iter().map(|hole| hole.id.as_str()).collect();
        assert_eq!(ids, ["CVE-3", "CVE-2", "CVE-1", "CVE-4"]);
        assert_eq!(app.worst[0].fixed_in.as_deref(), Some("1.21, 1.22"));
    }

    #[tokio::test]
    async fn a_scan_holds_up_only_its_own_server() {
        let busy = turn("srv_busy").await;
        let soon = Duration::from_millis(20);
        assert!(timeout(soon, turn("srv_busy")).await.is_err());
        assert!(timeout(soon, turn("srv_other")).await.is_ok());
        drop(busy);
        assert!(timeout(soon, turn("srv_busy")).await.is_ok());
    }

    #[test]
    fn an_image_the_scanner_does_not_know_is_not_called_clean() {
        assert_eq!(sum_up(""), ScannedApp::default());
        assert!(!sum_up("").known);
        assert!(sum_up("part\talpine\n").known);
    }

    #[test]
    fn only_critical_holes_that_can_be_closed_stop_a_deploy() {
        let of = |lines: &str| refuse_risky(&sum_up(&format!("part\tdebian\n{lines}")));
        assert_eq!(of("CRITICAL\tCVE-1\tzlib\t1.2\t\nHIGH\tCVE-2\tcurl\t8\t9\n").unwrap(), None);
        let why = of("CRITICAL\tCVE-3\topenssl\t3.0\t3.1\n").unwrap_err().public_message();
        assert!(why.contains("openssl 3.0 (CVE-3, closed in 3.1)"), "{why}");
        assert!(refuse_risky(&sum_up("")).unwrap().unwrap().contains("cannot tell"));
    }
}
