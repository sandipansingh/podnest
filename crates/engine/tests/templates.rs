//! Updates of one-click services, with real Docker.

use std::process::Command;

use podnest_core::{Config, new_id};
use podnest_engine::{
    host::{Host, LocalHost},
    templates::Copies,
};

fn docker(args: &[&str]) -> String {
    let out = Command::new("docker").args(args).output().unwrap();
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "docker {}: {error}", args.join(" "));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A volume of its own environment, and everything made next to it. Removed at the end.
struct Place {
    environment: String,
    volume: String,
    host: LocalHost,
}

impl Place {
    async fn new(subnet: &str) -> Self {
        let host = LocalHost::new("/var/run/docker.sock".into(), &Config::default());
        let environment = new_id("env");
        host.ensure_network(&environment, subnet).await.unwrap();
        let volume = new_id("vol");
        let label = format!("dev.podnest.environment={environment}");
        docker(&[
            "volume",
            "create",
            "--label",
            "dev.podnest.managed=true",
            "--label",
            &label,
            &volume,
        ]);
        Self { environment, volume, host }
    }

    fn copies(&self) -> Copies<'_> {
        Copies {
            host: &self.host,
            environment_id: &self.environment,
            service_id: &self.environment,
        }
    }

    /// Runs a script in the folder of the volume.
    fn sh(&self, script: &str) -> String {
        let mount = format!("{}:/data", self.volume);
        docker(&["run", "--rm", "-v", &mount, "-w", "/data", "busybox:1.37", "sh", "-c", script])
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let label = format!("label=dev.podnest.environment={}", self.environment);
        let list = Command::new("docker").args(["volume", "ls", "-q", "--filter", &label]).output();
        for volume in String::from_utf8_lossy(&list.unwrap().stdout).split_whitespace() {
            let _ = Command::new("docker").args(["volume", "rm", "-f", volume]).output();
        }
        let network = format!("podnest-{}", self.environment);
        let _ = Command::new("docker").args(["network", "rm", &network]).output();
    }
}

#[tokio::test]
async fn data_comes_back_as_it_was() {
    let place = Place::new("10.211.240.0/26").await;
    let volumes = [place.volume.clone()];
    let look = "find . -exec stat -c '%N %F %a %u:%g' {} + | sort && stat -c %Y . a \
                && cat 'a/b c' .hidden";
    place.sh(
        "mkdir a && echo one > 'a/b c' && echo two > .hidden && ln -s a/none link && mkfifo pipe \
         && chown 999:998 a . && chmod 700 . && chmod 640 .hidden && touch -d @1000 a",
    );
    let before = place.sh(look);

    let copies = place.copies();
    copies.check_room(&volumes).await.unwrap();
    copies.save(&volumes).await.unwrap();
    place
        .sh("echo changed > 'a/b c' && rm .hidden link && touch new && chmod 777 . && chown 0:0 .");
    // As after a crash in the middle: it can be done again.
    copies.put_back(&volumes).await.unwrap();
    copies.put_back(&volumes).await.unwrap();
    assert_eq!(place.sh(look), before);

    // The next update starts with a new copy, not with what the last one left.
    place.sh("rm -r a");
    copies.save(&volumes).await.unwrap();
    place.sh("touch new");
    copies.put_back(&volumes).await.unwrap();
    assert_eq!(place.sh("ls -A"), ".hidden\nlink\npipe");

    copies.remove(&volumes).await.unwrap();
    copies.remove(&volumes).await.unwrap();
    let label = format!("label=dev.podnest.environment={}", place.environment);
    assert_eq!(docker(&["volume", "ls", "-q", "--filter", &label]), place.volume);
}

/// Some databases make files that are mostly holes. The copy has no holes, so it needs all of it.
#[tokio::test]
async fn the_room_for_a_copy_counts_whole_files_once() {
    let place = Place::new("10.211.240.192/26").await;
    let copies = place.copies();
    let mb = 1024 * 1024;
    place.sh("truncate -s 300M holes && head -c 5242880 /dev/zero > full && ln full again");
    let size = copies.size(std::slice::from_ref(&place.volume)).await.unwrap();
    assert!((305 * mb..306 * mb).contains(&size), "{size}");
}

#[tokio::test]
async fn a_service_without_volumes_has_nothing_to_copy() {
    let place = Place::new("10.211.240.64/26").await;
    let copies = place.copies();
    assert_eq!(copies.size(&[]).await.unwrap(), 0);
    copies.check_room(&[]).await.unwrap();
    copies.save(&[]).await.unwrap();
    copies.put_back(&[]).await.unwrap();
    copies.remove(&[]).await.unwrap();
}

/// Docker would make an empty volume for a copy that is missing, and the data would be gone.
#[tokio::test]
async fn an_incomplete_copy_is_never_put_back() {
    let place = Place::new("10.211.240.128/26").await;
    let volumes = [place.volume.clone()];
    let copies = place.copies();
    place.sh("echo one > a");
    let refused = copies.put_back(&volumes).await.unwrap_err().public_message();
    assert!(refused.ends_with("the copy is not complete"), "{refused}");
    assert_eq!(place.sh("cat a"), "one");

    // As if the server had stopped in the middle of copying.
    copies.save(&volumes).await.unwrap();
    let copy = format!("{}.before-update:/copy", place.volume);
    docker(&["run", "--rm", "-v", &copy, "busybox:1.37", "rm", "/copy/whole", "/copy/data/a"]);
    copies.put_back(&volumes).await.unwrap_err();
    assert_eq!(place.sh("cat a"), "one");

    copies.save(&volumes).await.unwrap();
    place.sh("rm a");
    copies.put_back(&volumes).await.unwrap();
    assert_eq!(place.sh("cat a"), "one");
}
