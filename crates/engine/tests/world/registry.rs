//! An image registry for one test.

use std::{fs, process::Command};

use podnest_core::new_id;
use tokio::{net::TcpStream, time::sleep};

use super::docker;

pub struct Registry {
    name: String,
    /// Images here are called `<address>/<name>`.
    pub address: String,
    /// Where `docker` keeps the login of this test, and not the one of whoever runs it.
    login: Option<tempfile::TempDir>,
}

/// The only ones who may use a private registry here.
pub const USERNAME: &str = "dana";
pub const PASSWORD: &str = "hunter2";
/// What `htpasswd -Bbn` makes of both.
const HTPASSWD: &str = "dana:$2y$05$9LYKOa12Z9oWomv3ye4BJOse67c/3do1V1mY9aWM4Zy0DY6LCpHZi\n";

impl Registry {
    pub async fn start() -> Self {
        let name = new_id("podnest-test-registry");
        docker(&["run", "-d", "--name", &name, "-p", "127.0.0.1::5000", "registry:2"]);
        Self::ready(name, None).await
    }

    /// One that answers only those with the login.
    pub async fn private() -> Self {
        let name = new_id("podnest-test-registry");
        create_private(&name, &["-p", "127.0.0.1::5000"]);
        let registry = Self::ready(name, Some(tempfile::tempdir().unwrap())).await;
        registry.docker(&["login", &registry.address, "-u", USERNAME, "-p", PASSWORD]);
        registry
    }

    /// Another private one with the same images, that only this container reaches.
    pub fn private_inside(&self, container: &str, port: u16) -> Self {
        let (name, address) = (new_id("podnest-test-registry"), format!("127.0.0.1:{port}"));
        let network = format!("container:{container}");
        let listen = format!("REGISTRY_HTTP_ADDR={address}");
        create_private(
            &name,
            &["--network", &network, "--volumes-from", &self.name, "-e", &listen],
        );
        Self { name, address, login: None }
    }

    /// The digest of an image in a private registry.
    pub async fn digest(&self, image: &str) -> String {
        let (name, tag) = image.split_once(':').unwrap();
        let kinds = "application/vnd.oci.image.index.v1+json, \
                     application/vnd.oci.image.manifest.v1+json, \
                     application/vnd.docker.distribution.manifest.list.v2+json, \
                     application/vnd.docker.distribution.manifest.v2+json";
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let answer = client
            .head(format!("http://{}/v2/{name}/manifests/{tag}", self.address))
            .basic_auth(USERNAME, Some(PASSWORD))
            .header("Accept", kinds)
            .send()
            .await
            .unwrap();
        answer.headers()["docker-content-digest"].to_str().unwrap().to_owned()
    }

    /// Runs `docker` with the login, if there is one.
    pub fn docker(&self, args: &[&str]) -> String {
        let folder = self.login.as_ref().map(|folder| folder.path().display().to_string());
        let mut all = folder.as_deref().map_or(vec![], |folder| vec!["--config", folder]);
        all.extend(args);
        docker(&all)
    }

    async fn ready(name: String, login: Option<tempfile::TempDir>) -> Self {
        let address = docker(&["port", &name, "5000/tcp"]);
        let registry = Self { name, address, login };
        for _ in 0..100 {
            let path = format!("http://{}/v2/", registry.address);
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            if TcpStream::connect(&registry.address).await.is_ok()
                && client.get(path).send().await.is_ok()
            {
                return registry;
            }
            sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the registry did not start");
    }

    /// Publishes a site with this text that listens on port 3000, and keeps no copy in Docker.
    pub fn publish(&self, image: &str, text: &str) -> String {
        self.publish_with(image, text, "")
    }

    /// The same, with more lines at the end of its Dockerfile.
    pub fn publish_with(&self, image: &str, text: &str, more: &str) -> String {
        let folder = tempfile::tempdir().unwrap();
        let site = "FROM busybox:1.37\nCOPY index.html /www/\nEXPOSE 3000\n\
                    CMD [\"httpd\", \"-f\", \"-p\", \"3000\", \"-h\", \"/www\"]\n";
        // Different in each test. Docker sees equal ones as one image, and while a test beside this
        // one removes its last name, the image can go although it just got a new name here.
        let own = format!("LABEL test={}", self.name);
        fs::write(folder.path().join("Dockerfile"), format!("{site}{own}\n{more}\n")).unwrap();
        fs::write(folder.path().join("index.html"), text).unwrap();
        let name = format!("{}/{image}", self.address);
        docker(&["build", "-q", "-t", &name, &folder.path().display().to_string()]);
        self.docker(&["push", "-q", &name]);
        docker(&["rmi", &name]);
        name
    }
}

fn create_private(name: &str, place: &[&str]) {
    let mut args = vec!["create", "--name", name];
    args.extend(["-e", "REGISTRY_AUTH=htpasswd", "-e", "REGISTRY_AUTH_HTPASSWD_REALM=test"]);
    args.extend(["-e", "REGISTRY_AUTH_HTPASSWD_PATH=/htpasswd"]);
    args.extend(place);
    args.push("registry:2");
    docker(&args);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("htpasswd");
    fs::write(&file, HTPASSWD).unwrap();
    docker(&["cp", &file.display().to_string(), &format!("{name}:/htpasswd")]);
    docker(&["start", name]);
}

impl Drop for Registry {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "-f", "-v", &self.name]).output();
        let of_this = format!("reference={}/*", self.address);
        let args = ["images", "--filter", &of_this, "--format", "{{.Repository}}:{{.Tag}}"];
        let Ok(out) = Command::new("docker").args(args).output() else { return };
        for image in String::from_utf8_lossy(&out.stdout).split_whitespace() {
            let _ = Command::new("docker").args(["rmi", "-f", image]).output();
        }
    }
}
