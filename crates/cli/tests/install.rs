//! The scripts that people install the program with, against a stand-in for the downloads.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const PROGRAM: &str = if cfg!(windows) { "podnest.exe" } else { "podnest" };

/// The names the workflow `cli.yml` gives them.
fn package() -> String {
    let system = std::env::consts::OS;
    let chip = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
    format!("podnest-{system}-{chip}.{}", if cfg!(windows) { "zip" } else { "tar.gz" })
}

fn run(program: &str, args: &[&str], folder: &Path) -> String {
    let out = Command::new(program).args(args).current_dir(folder).output().unwrap();
    assert!(out.status.success(), "{program}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

struct Downloads {
    root: tempfile::TempDir,
    address: String,
}

impl Downloads {
    /// The newest release and version 1.2.3 hold the same program.
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let latest = root.path().join("latest/download");
        fs::create_dir_all(&latest).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_podnest"), latest.join(PROGRAM)).unwrap();
        let name = package();
        let sum = if cfg!(windows) {
            let pack = format!("Compress-Archive {PROGRAM} {name}; (Get-FileHash {name}).Hash");
            run("powershell", &["-NoProfile", "-Command", &pack], &latest)
        } else {
            let pack = format!(
                "tar -czf {name} {PROGRAM}; if command -v sha256sum >/dev/null; then \
                 sha256sum {name}; else shasum -a 256 {name}; fi"
            );
            run("sh", &["-c", &pack], &latest)
        };
        let sum = sum.split_whitespace().next().unwrap().to_lowercase();
        let other = "0".repeat(64);
        fs::write(latest.join("SHA256SUMS"), format!("{other}  other-{name}\n{sum}  {name}\n"))
            .unwrap();
        let version = root.path().join("download/v1.2.3");
        fs::create_dir_all(&version).unwrap();
        for file in ["SHA256SUMS", &name] {
            fs::copy(latest.join(file), version.join(file)).unwrap();
        }

        let folder = root.path().to_owned();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let files = axum::Router::new().fallback(async move |uri: axum::http::Uri| {
            fs::read(folder.join(&uri.path()[1..])).map_err(|_| axum::http::StatusCode::NOT_FOUND)
        });
        tokio::spawn(async { axum::serve(listener, files).await.unwrap() });
        Self { root, address }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.path().join("latest/download").join(name)
    }

    /// Where it is installed. The space is on purpose.
    fn target(&self) -> PathBuf {
        self.root.path().join("my programs")
    }

    async fn install(&self, script: &str, version: Option<&str>) -> Output {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-Command", script]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        command
            .env("PODNEST_DOWNLOADS", &self.address)
            .env("PODNEST_INSTALL_DIR", self.target())
            .env_remove("PODNEST_VERSION");
        if let Some(version) = version {
            command.env("PODNEST_VERSION", version);
        }
        tokio::task::spawn_blocking(move || command.output().unwrap()).await.unwrap()
    }

    fn installed(&self) -> Vec<String> {
        let Ok(files) = fs::read_dir(self.target()) else { return vec![] };
        files.map(|file| file.unwrap().file_name().into_string().unwrap()).collect()
    }
}

const SCRIPT: &str = if cfg!(windows) {
    include_str!("../install/cli.ps1")
} else {
    include_str!("../install/cli.sh")
};

fn said(out: &Output) -> String {
    String::from_utf8_lossy(&[out.stdout.as_slice(), &out.stderr].concat()).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn it_installs_the_program_and_replaces_it() {
    let downloads = Downloads::new().await;
    for version in [None, Some("1.2.3")] {
        let out = downloads.install(SCRIPT, version).await;
        assert!(out.status.success(), "{}", said(&out));
        assert!(said(&out).contains(concat!("Installed podnest ", env!("CARGO_PKG_VERSION"))));
        assert_eq!(downloads.installed(), [PROGRAM]);
    }
    let program = downloads.target().join(PROGRAM);
    let shown = run(program.to_str().unwrap(), &["--version"], downloads.root.path());
    assert_eq!(shown.trim(), concat!("podnest ", env!("CARGO_PKG_VERSION")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_or_unknown_download_is_not_installed() {
    let downloads = Downloads::new().await;
    let sums = fs::read_to_string(downloads.file("SHA256SUMS")).unwrap();

    let out = downloads.install(SCRIPT, Some("9.9.9")).await;
    assert!(!out.status.success(), "{}", said(&out));

    fs::write(downloads.file("SHA256SUMS"), sums.lines().next().unwrap()).unwrap();
    let out = downloads.install(SCRIPT, None).await;
    assert!(!out.status.success());
    assert!(said(&out).contains("no checksum"), "{}", said(&out));

    fs::write(downloads.file("SHA256SUMS"), sums).unwrap();
    let mut changed = fs::read(downloads.file(&package())).unwrap();
    changed.push(0);
    fs::write(downloads.file(&package()), changed).unwrap();
    let out = downloads.install(SCRIPT, None).await;
    assert!(!out.status.success());
    assert!(said(&out).contains("is wrong"), "{}", said(&out));

    assert!(downloads.installed().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_was_cut_off_does_nothing() {
    let downloads = Downloads::new().await;
    let lines: Vec<_> = SCRIPT.trim_end().lines().collect();
    downloads.install(&lines[..lines.len() - 1].join("\n"), None).await;
    assert!(downloads.installed().is_empty());
}
