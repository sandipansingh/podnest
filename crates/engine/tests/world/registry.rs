//! An image registry for one test.

use std::{fs, process::Command};

use podnest_core::new_id;
use tokio::{net::TcpStream, time::sleep};

use super::docker;

pub struct Registry {
    name: String,
    /// Images here are called `<address>/<name>`.
    pub address: String,
}

impl Registry {
    pub async fn start() -> Self {
        let name = new_id("podnest-test-registry");
        docker(&["run", "-d", "--name", &name, "-p", "127.0.0.1::5000", "registry:2"]);
        let address = docker(&["port", &name, "5000/tcp"]);
        let registry = Self { name, address };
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
        let folder = tempfile::tempdir().unwrap();
        let site = "FROM busybox:1.37\nCOPY index.html /www/\nEXPOSE 3000\n\
                    CMD [\"httpd\", \"-f\", \"-p\", \"3000\", \"-h\", \"/www\"]\n";
        fs::write(folder.path().join("Dockerfile"), site).unwrap();
        fs::write(folder.path().join("index.html"), text).unwrap();
        let name = format!("{}/{image}", self.address);
        docker(&["build", "-q", "-t", &name, &folder.path().display().to_string()]);
        docker(&["push", "-q", &name]);
        docker(&["rmi", &name]);
        name
    }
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
