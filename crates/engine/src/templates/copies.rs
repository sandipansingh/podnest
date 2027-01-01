//! Copies of a service's volumes, made before an update so that it can go back with its data.
//!
//! Nothing may use the volumes while they are copied.

use std::{fmt::Write, time::Duration};

use futures_util::TryStreamExt;
use podnest_core::{ContainerSpec, Error, Mount, Result};
use tokio::time::{sleep, timeout};

use crate::host::{Host, RESERVED_BYTES};

const IMAGE: &str = "busybox:1.37";
/// What the copy says is a number or a reason.
const MOST_TEXT: usize = 1024 * 1024;
const LONGEST_READ: Duration = Duration::from_secs(30);
const LOOK_EVERY: Duration = Duration::from_millis(200);
/// `cp` needs next to nothing, but what waits for the disk counts too. With 256 MB, newer versions of
/// Linux end the copy of a large file when the disk is slower than the reading.
const MEMORY_MB: u64 = 1024;

/// Fills the folder `$2` with what is in `$1`: owners, rights, links and times too. Only a link's
/// own time is new.
const FILL: &str = r#"
set -e
fill() {
  find "$2" -mindepth 1 -delete
  cp -a "$1/." "$2/"
  chown "$(stat -c %u:%g "$1")" "$2"
  chmod "$(stat -c %a "$1")" "$2"
}
"#;

/// A copy lies in the folder `data` of its volume. The file `whole` is written last, when all of
/// them are on the disk.
const SAVE: &str = r#"
rm -f /to*/whole
sync
for from in /from*; do
  to=/to${from#/from}/data
  mkdir -p "$to"
  fill "$from" "$to"
done
sync
for to in /to*; do touch "$to/whole"; done
sync
"#;

/// Docker makes an empty volume where one is missing, so nothing is touched before every copy is
/// known to be whole.
const PUT_BACK: &str = r#"
for from in /from*; do
  if [ ! -e "$from/whole" ]; then echo "the copy is not complete" >&2; exit 1; fi
done
for from in /from*; do fill "$from/data" "/to${from#/from}"; done
sync
"#;

/// The bytes that a copy needs. `cp` fills holes, so a file counts with its whole length, and with
/// its blocks if these are more. A file with several names is copied once. The service still runs
/// here, so files may vanish, but any other problem ends it without a number.
const SIZE: &str = r#"
find /from* -exec stat -c '%h %d:%i %s %b' {} + 2>/tmp/problems | awk '
  $1 > 1 && seen[$2]++ { next }
  { blocks = $4 * 512; sum += $3 > blocks ? $3 : blocks }
  END { printf "%.0f\n", sum }' >/tmp/sum
if grep -v "No such file" /tmp/problems >&2; then exit 1; fi
cat /tmp/sum
"#;

/// The copies of one service. Every step can be repeated after a crash.
pub struct Copies<'a> {
    pub host: &'a dyn Host,
    pub environment_id: &'a str,
    pub service_id: &'a str,
}

impl Copies<'_> {
    /// Fails if a copy would not fit. The error is written for the person who asked for the update.
    pub async fn check_room(&self, volumes: &[String]) -> Result<()> {
        let size = self.size(volumes).await?;
        let free = self.host.disk().await?.free_bytes.saturating_sub(RESERVED_BYTES);
        if size <= free {
            return Ok(());
        }
        let gb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        Err(Error::conflict(format!(
            "The server's disk has no room for a copy of the data, which is made before every \
             update. It needs {:.1} GB, and {:.1} GB can be used. Free some space and try again.",
            gb(size),
            gb(free)
        )))
    }

    /// How many bytes copies of these volumes need.
    pub async fn size(&self, volumes: &[String]) -> Result<u64> {
        if volumes.is_empty() {
            return Ok(0);
        }
        let mounts = volumes.iter().enumerate();
        let mounts = mounts.map(|(n, volume)| mount(volume, format!("/from{n}"), true)).collect();
        bytes(&self.run(SIZE, mounts).await?)
    }

    /// Copies the volumes. An older copy is replaced.
    pub async fn save(&self, volumes: &[String]) -> Result<()> {
        self.copy(SAVE, volumes.iter().map(|volume| (volume.clone(), copy_of(volume)))).await
    }

    /// Replaces the volumes with their copies, and keeps the copies. If one of them is missing or
    /// was not finished, this fails and changes nothing.
    pub async fn put_back(&self, volumes: &[String]) -> Result<()> {
        self.copy(PUT_BACK, volumes.iter().map(|volume| (copy_of(volume), volume.clone()))).await
    }

    pub async fn remove(&self, volumes: &[String]) -> Result<()> {
        // It still holds them after a crash.
        self.host.remove(&self.name()).await?;
        for volume in volumes {
            self.host.remove_volume(&copy_of(volume)).await?;
        }
        Ok(())
    }

    async fn copy(
        &self,
        script: &str,
        pairs: impl Iterator<Item = (String, String)>,
    ) -> Result<()> {
        let mounts: Vec<_> = pairs
            .enumerate()
            .flat_map(|(n, (from, to))| {
                [mount(&from, format!("/from{n}"), true), mount(&to, format!("/to{n}"), false)]
            })
            .collect();
        if mounts.is_empty() {
            return Ok(());
        }
        self.run(&format!("{FILL}{script}"), mounts).await.map(drop)
    }

    fn name(&self) -> String {
        format!("copy-{}", self.service_id)
    }

    /// Runs a script next to the volumes, and gives what it wrote.
    async fn run(&self, script: &str, mounts: Vec<Mount>) -> Result<String> {
        self.host.pull_image(IMAGE).await?;
        let name = self.name();
        // Left behind by a crash.
        self.host.remove(&name).await?;
        let spec = ContainerSpec {
            name,
            image: IMAGE.to_owned(),
            command: Some(["sh", "-c", script].map(String::from).into()),
            environment_id: self.environment_id.to_owned(),
            mounts,
            memory_mb: MEMORY_MB,
            ..Default::default()
        };
        let id = self.host.start(&spec).await?;
        let result = self.finish(&id).await;
        self.host.remove(&id).await?;
        result
    }

    async fn finish(&self, id: &str) -> Result<String> {
        // How long it takes depends on how much there is, so there is no limit.
        let state = loop {
            let state = self.host.state(id).await?;
            let state = state.ok_or_else(|| Error::conflict("The copy was stopped."))?;
            if state.exit_code.is_some() {
                break state;
            }
            sleep(LOOK_EVERY).await;
        };
        let read = async {
            let mut text = String::new();
            let mut lines = self.host.logs(id, 0, false).await?;
            while let Some(line) = lines.try_next().await? {
                writeln!(text, "{}", line.text).ok();
                if text.len() > MOST_TEXT {
                    return Err(Error::conflict("The copy wrote more than Podnest can keep."));
                }
            }
            Ok(text)
        };
        let late = |_| Error::conflict("Reading what the copy says took too long.");
        let text = timeout(LONGEST_READ, read).await.map_err(late)??;
        if state.exit_code == Some(0) {
            return Ok(text);
        }
        // The shell only writes "Killed".
        let last = if state.perhaps_out_of_memory() {
            "it was stopped by the server, which may be short of memory"
        } else {
            text.lines().last().unwrap_or("no reason was given")
        };
        Err(Error::conflict(format!("The service's data could not be copied: {last}")))
    }
}

/// Without a number nobody knows whether a copy fits, so that is never taken for "nothing".
fn bytes(text: &str) -> Result<u64> {
    let unknown = || Error::conflict("The size of the service's data could not be read.");
    text.trim().parse().map_err(|_| unknown())
}

fn copy_of(volume: &str) -> String {
    format!("{volume}.before-update")
}

fn mount(volume: &str, target: String, read_only: bool) -> Mount {
    Mount { source: volume.to_owned(), target, read_only }
}

#[cfg(test)]
mod tests {
    use super::bytes;

    #[test]
    fn an_unknown_size_is_not_nothing() {
        assert_eq!(bytes("120\n").unwrap(), 120);
        assert!(bytes("").is_err());
        assert!(bytes("awk: out of memory").is_err());
    }
}
