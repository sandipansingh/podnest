//! The Versity gateway, a real S3 server.

use std::{process::Command, thread::sleep, time::Duration};

pub struct Storage(String);

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

impl Storage {
    /// Also returns its address. The bucket is `backups`, and the keys are `podnest` and
    /// `secret-of-the-storage`.
    pub async fn start() -> (Self, String) {
        let id = docker(&[
            "run",
            "-d",
            "-p",
            "127.0.0.1::7070",
            "-e",
            "ROOT_ACCESS_KEY=podnest",
            "-e",
            "ROOT_SECRET_KEY=secret-of-the-storage",
            "versity/versitygw:v1.12.0",
            "posix",
            "/tmp",
        ]);
        let storage = Self(id);
        docker(&["exec", &storage.0, "mkdir", "/tmp/backups"]);
        let address = docker(&["port", &storage.0, "7070/tcp"]);
        while reqwest::get(format!("http://{address}")).await.is_err() {
            sleep(Duration::from_millis(100));
        }
        (storage, address)
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", "-v", &self.0]).output().ok();
    }
}
