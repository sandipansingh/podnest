//! A real disk that fills up to 84%, 85%, 90% and 95%: what Podnest's own cleaning takes from it, and
//! what stays. It writes the whole list down.
//!
//! The Docker of this computer needs its data on a small disk of its own. Only on a machine that is
//! thrown away afterwards, with no other Docker running:
//! ```sh
//! truncate -s 24G /small.img && mkfs.ext4 -q /small.img
//! mkdir -p /small && mount -o loop /small.img /small
//! dockerd --data-root /small/docker &
//! PODNEST_TEST_FULL_DISK=/small scripts/test.sh -p podnest-engine --test full_disk -- --ignored --nocapture
//! ```

mod world;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    process::Command,
    time::Duration,
};

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        compose::{CreateCompose, Stack},
        databases::{CreateDatabase, NewDatabase},
        deploys::{CreateDeploy, Rollback, StopApp},
        make_room::{LastCleaning, Rules, is_busy, last},
        volumes::CreateVolume,
    },
};
use podnest_core::new_id;
use podnest_db::{entities::deploys, kinds::DeployState};
use podnest_engine::make_room::order_due;
use serde_json::json;
use world::{App, World, docker, make_room_rules, run, runs};

const MB: u64 = 1024 * 1024;

/// How full the disk is, as the cleaning counts it, and how many MB are free.
fn disk() -> (u64, u64) {
    let out = Command::new("df").args(["-PB1", folder().to_str().unwrap()]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let words: Vec<&str> = text.lines().last().unwrap().split_whitespace().collect();
    let (total, free): (u64, u64) = (words[1].parse().unwrap(), words[3].parse().unwrap());
    ((total - free) * 100 / total, free / MB)
}

fn folder() -> PathBuf {
    std::env::var("PODNEST_TEST_FULL_DISK").expect("PODNEST_TEST_FULL_DISK").into()
}

/// A file outside of Docker, such as somebody's data. It makes the disk exactly this full.
struct Filler(PathBuf);

impl Filler {
    fn to(percent: u64) -> Self {
        let file = Self(folder().join(new_id("filler")));
        let out = Command::new("df").args(["-PB1", folder().to_str().unwrap()]).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let words: Vec<&str> = text.lines().last().unwrap().split_whitespace().collect();
        let (total, free): (u64, u64) = (words[1].parse().unwrap(), words[3].parse().unwrap());
        let wanted = total - total * percent / 100;
        assert!(free > wanted, "the disk is already fuller than {percent}%");
        // A little more, because the percent is rounded down.
        let size = (free - wanted + 20 * MB).to_string();
        let out = Command::new("fallocate").args(["-l", &size]).arg(&file.0).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(disk().0, percent);
        file
    }
}

impl Drop for Filler {
    fn drop(&mut self) {
        fs::remove_file(&self.0).ok();
    }
}

/// Everything that Docker has, each with what it is.
fn all() -> BTreeSet<String> {
    let lists: [(&str, &[&str]); 5] = [
        ("image", &["images", "--no-trunc", "--format", "{{.Repository}}:{{.Tag}}"]),
        ("untagged image", &["images", "-q", "--no-trunc", "--filter", "dangling=true"]),
        ("volume", &["volume", "ls", "-q"]),
        ("container", &["ps", "-a", "--no-trunc", "--format", "{{.Names}}"]),
        ("network", &["network", "ls", "--format", "{{.Name}}"]),
    ];
    let mut all = BTreeSet::new();
    for (kind, command) in lists {
        for line in docker(command).lines().filter(|line| !line.contains("<none>")) {
            all.insert(format!("{kind} {line}"));
        }
    }
    all
}

/// The data of a volume as one checksum.
fn sum(volume: &str) -> String {
    let mount = format!("{volume}:/v:ro");
    let sums = "cd /v && find . -type f | sort | xargs sha256sum | sha256sum";
    docker(&["run", "--rm", "-v", &mount, "busybox:1.37", "sh", "-c", sums])
}

/// How many entries, and how much, the cache of Docker's own builder has. People use it by hand.
fn own_cache() -> String {
    docker(&["system", "df", "--format", "{{.Type}} {{.TotalCount}} {{.Size}}"])
        .lines()
        .find(|line| line.starts_with("Build Cache"))
        .unwrap()
        .to_owned()
}

/// A Dockerfile whose layer has this many MB that no other image has.
fn large(mb: usize) -> String {
    format!(
        "FROM busybox:1.37\nCOPY . /app\nRUN head -c {}000000 /dev/urandom > /large\n\
         CMD exec httpd -f -p $PORT -h /app/www\n",
        mb
    )
}

async fn version(app: &App<'_>, text: &str, mb: usize) -> deploys::Model {
    app.push(&[("Dockerfile", &large(mb)), ("www/index.html", text)]);
    let row = app.deploy().await;
    assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
    row
}

fn packed(text: &str, mb: usize) -> Vec<u8> {
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir(folder.path().join("www")).unwrap();
    fs::write(folder.path().join("Dockerfile"), large(mb)).unwrap();
    fs::write(folder.path().join("www/index.html"), text).unwrap();
    let args = ["-czf", "-", "-C", folder.path().to_str().unwrap(), "."];
    Command::new("tar").args(args).output().unwrap().stdout
}

/// What people made with Docker beside Podnest.
struct Others {
    name: String,
    /// Each with its checksum.
    volumes: BTreeMap<String, String>,
    cache: String,
}

impl Others {
    fn make(child_of: &str) -> Self {
        let name = new_id("others").replace('_', "-");
        let folder = tempfile::tempdir().unwrap();
        let build = |tag: &str, file: &str| {
            fs::write(folder.path().join("Dockerfile"), file).unwrap();
            docker(&["build", "-q", "-t", tag, folder.path().to_str().unwrap()]);
        };
        let random = |mb: usize| format!("RUN head -c {mb}000000 /dev/urandom > /large\n");
        // Two builds with one name: the first one has no name any more.
        for round in 0..2 {
            let file = format!("FROM busybox:1.37\nRUN echo {round}\n{}", random(50));
            build(&format!("{name}/app:latest"), &file);
        }
        build(&format!("{name}/app:old"), &format!("FROM busybox:1.37\n{}", random(50)));
        // Made from a version of a Podnest app.
        build(&format!("{name}/child:1"), &format!("FROM {child_of}\nRUN echo child > /child\n"));
        // Looks like one of Podnest's, but no deploy of this install made it.
        let (service, deploy) = (new_id("svc"), new_id("dep"));
        docker(&["tag", &format!("{name}/app:old"), &format!("podnest-app/{service}:{deploy}")]);

        let fill = "head -c 50000000 /dev/urandom > /v/data";
        let (used, unused) = (format!("{name}-used"), format!("{name}-unused"));
        for volume in [&used, &unused] {
            docker(&["volume", "create", volume]);
            let mount = format!("{volume}:/v");
            docker(&["run", "--rm", "-v", &mount, "busybox:1.37", "sh", "-c", fill]);
        }
        let anonymous = docker(&["volume", "create"]);
        let mount = format!("{anonymous}:/v");
        docker(&["run", "--rm", "-v", &mount, "busybox:1.37", "sh", "-c", fill]);
        docker(&["network", "create", &format!("{name}-network")]);
        let (runs, stopped) = (format!("{name}-runs"), format!("{name}-stopped"));
        let mount = format!("{used}:/v");
        let image = format!("{name}/app:latest");
        docker(&["run", "-d", "--init", "--name", &runs, "-v", &mount, &image, "sleep", "99999"]);
        docker(&["create", "--name", &stopped, &format!("{name}/app:old"), "true"]);
        let volumes = [used, unused, anonymous].into_iter().map(|volume| {
            let sum = sum(&volume);
            (volume, sum)
        });
        Self { volumes: volumes.collect(), cache: own_cache(), name }
    }

    fn check(&self) {
        for (volume, before) in &self.volumes {
            assert_eq!(&sum(volume), before, "{volume}");
        }
        assert_eq!(runs(&format!("{}-runs", self.name)), Some(true));
        assert_eq!(own_cache(), self.cache, "the cache of Docker's own builder");
    }
}

/// Lets the time pass that Podnest waits between two cleanings, and then does what is due.
async fn look(world: &World) -> Option<LastCleaning> {
    world.team.clock.advance(Duration::from_secs(16 * 60));
    world.finish().await;
    order_due(&world.engine).await.unwrap();
    if !is_busy(world.cx.db.read(), LOCAL_SERVER).await.unwrap() {
        return None;
    }
    world.finish().await;
    last(world.cx.db.read(), LOCAL_SERVER).await.unwrap()
}

/// One install whose disk is filled to `percent` twice: first with a build cache, then without one.
async fn fill(percent: u64) {
    println!("\n=== {percent}% ===");
    let world = World::new().await;
    world.wants_messages().await;
    // As it is for everybody. The world switches it off.
    make_room_rules(&world.cx, Rules::default()).await;

    let mut names = BTreeMap::new();
    let shop = world.app("shop").await;
    let uploads = world.act(CreateVolume::new(&shop.id, "Uploads", "/srv/uploads")).await.id;
    let mut olds = Vec::new();
    for number in 1..=6 {
        let row = version(&shop, &format!("shop {number}"), 300).await;
        names.insert(row.id.clone(), format!("shop #{number}"));
        olds.push(row);
    }
    let shop_live = &olds[5].id;
    docker(&["exec", shop_live, "sh", "-c", "head -c 50000000 /dev/urandom > /srv/uploads/data"]);

    let stopped = world.app("stopped").await;
    let mut stopped_rows = Vec::new();
    for number in 1..=3 {
        let row = version(&stopped, &format!("stopped {number}"), 100).await;
        names.insert(row.id.clone(), format!("stopped #{number}"));
        stopped_rows.push(row);
    }
    world.act(StopApp { id: stopped.id.clone() }).await;
    world.finish().await;

    let folder = world.upload_app("folder").await;
    let mut folder_rows = Vec::new();
    for number in 1..=3 {
        let row = folder.upload(&packed(&format!("folder {number}"), 100)).await;
        assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
        names.insert(row.id.clone(), format!("folder #{number}"));
        folder_rows.push(row);
    }

    // A version that never answers: its image is built, and then it is not used.
    let broken = world.app("broken").await;
    broken.set("health_timeout_seconds", json!(5)).await;
    let crash = "FROM busybox:1.37\nRUN head -c 100000000 /dev/urandom > /large\nCMD exit 1\n";
    broken.push(&[("Dockerfile", crash)]);
    let failed = broken.deploy().await;
    assert_eq!(failed.state, DeployState::Failed);
    names.insert(failed.id.clone(), "broken #1 (failed)".into());
    let failed_image = format!("podnest-app/{}:{}", broken.id, failed.id);
    // It is deleted at once when it fails. So this is one where that did not work.
    docker(&["tag", &format!("podnest-app/{}:{}", folder.id, folder_rows[0].id), &failed_image]);

    let mut stack = Stack::new(
        "services: { web: { build: ., init: true, expose: [80], volumes: ['files:/files'] } }\n\
         volumes: { files: {} }",
    );
    let file = "FROM busybox:1.37\nRUN mkdir /www && echo hi > /www/index.html\n\
                CMD echo kept > /files/data; exec httpd -f -h /www\n";
    stack.files.insert("Dockerfile".into(), file.into());
    let project = world.act(CreateCompose::new(&world.environment, "stack", stack)).await.id;
    world.remember_images(&project);
    for number in 1..=3 {
        let deploy = world.act(CreateDeploy::new(&project, None)).await.id;
        world.finish().await;
        let row = world.deploy(&deploy).await;
        assert_eq!(row.state, DeployState::Ready, "{:?}", row.reason);
        names.insert(deploy, format!("project #{number}"));
    }

    let database = new_id("db").replace('_', "-");
    let new = NewDatabase {
        environment_id: world.environment.clone(),
        server_id: LOCAL_SERVER.into(),
        name: database.clone(),
        engine: "postgres".into(),
        ..Default::default()
    };
    world.act(CreateDatabase::new(new).unwrap()).await;
    world.finish().await;
    let ask = |sql: &str| {
        let command = format!("psql -XqAt -U \"$POSTGRES_USER\" -d \"$POSTGRES_DB\" -c \"{sql}\"");
        docker(&["exec", &database, "sh", "-c", &command])
    };
    ask("CREATE TABLE t (v text); INSERT INTO t VALUES ('kept')");

    let others = Others::make(&format!("podnest-app/{}:{}", shop.id, olds[1].id));
    let uploads_sum = sum(&uploads);
    world.team.clock.advance(Duration::from_secs(16 * 60));
    world.finish().await;

    let readable = |line: &str| {
        names.iter().find(|(id, _)| line.contains(&**id)).map_or(line.to_owned(), |(_, name)| {
            format!("{} {name}", line.split(' ').next().unwrap())
        })
    };
    let start = all();
    let mut gone = BTreeSet::new();
    for round in ["with a build cache", "filled again, without a build cache"] {
        let _filler = Filler::to(percent);
        let (before, full) = (all(), disk());
        let done = look(&world).await;
        let (after, now) = (all(), disk());
        println!(
            "-- {round}\n   {}% ({} MB free) -> {}% ({} MB free)",
            full.0, full.1, now.0, now.1
        );
        println!("   {done:?}");
        for line in before.difference(&after) {
            println!("   gone: {}", readable(line));
            gone.insert(readable(line));
        }
        let added: Vec<_> = after.difference(&before).collect();
        assert!(added.is_empty(), "{added:?}");
        if percent < 85 {
            assert_eq!(done, None);
            assert_eq!(before, after);
            continue;
        }
        let done = done.expect("it was not cleaned");
        if now.0 < 85 {
            assert_eq!(done.problem, None);
        } else {
            // The rest is data, and people are told so. Everything that may go is gone.
            assert!(done.problem.unwrap().contains("nothing is left"));
            let left = all();
            let spare = olds[..4].iter().chain(&stopped_rows[..1]);
            for row in spare {
                assert!(!left.iter().any(|line| line.contains(&row.id)), "{}", names[&row.id]);
            }
        }
        // Nothing more goes than it has to.
        assert!(done.versions == 0 || now.0 >= 75, "{}% is more than it needs", now.0);
        others.check();
        assert_eq!(sum(&uploads), uploads_sum);
    }
    for line in all() {
        println!("   stays: {}", readable(&line));
    }

    // Only these may go at all.
    let may: BTreeSet<String> =
        ["shop #1", "shop #2", "shop #3", "shop #4", "stopped #1", "broken #1 (failed)"]
            .into_iter()
            .flat_map(|name| [format!("image {name}"), format!("container {name}")])
            .collect();
    assert!(gone.is_subset(&may), "{:?}", gone.difference(&may).collect::<Vec<_>>());
    assert!(
        start.iter().filter(|line| line.starts_with("volume")).all(|line| all().contains(line))
    );
    assert_eq!(shop.visit("/").await, (200, "shop 6".into()));
    assert_eq!(folder.visit("/").await, (200, "folder 3".into()));
    assert_eq!(ask("SELECT v FROM t"), "kept");
    let web = docker(&["ps", "-q", "--filter", &format!("name={project}-web")]);
    assert_eq!(docker(&["exec", &web, "cat", "/files/data"]), "kept");
    // The way back is open, and the next build works.
    world.act(Rollback { deploy_id: olds[4].id.clone() }).await;
    world.finish().await;
    assert_eq!(shop.visit("/").await, (200, "shop 5".into()));
    version(&world.app("after").await, "new", 50).await;

    for container in ["runs", "stopped"] {
        docker(&["rm", "-fv", &format!("{}-{container}", others.name)]);
    }
    for volume in others.volumes.keys() {
        docker(&["volume", "rm", volume]);
    }
    docker(&["network", "rm", &format!("{}-network", others.name)]);
}

#[test]
#[ignore = "needs PODNEST_TEST_FULL_DISK, a small disk of its own for this computer's Docker"]
fn a_disk_that_fills_up_loses_only_what_nobody_needs() {
    assert!(folder().is_dir());
    run(async {
        let only = std::env::var("PODNEST_TEST_FULL_PERCENT").ok();
        for percent in [84, 85, 90, 95] {
            if only.as_ref().is_none_or(|only| *only == percent.to_string()) {
                fill(percent).await;
            }
        }
    });
}
