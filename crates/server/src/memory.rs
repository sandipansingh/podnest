//! Gives memory that is free again back to the server.
//!
//! The start needs much more memory than the work after it, for example for the description of the
//! API. All of it is freed, but glibc keeps it, because small parts that are still in use lie between.

use std::time::Duration;

/// After the start, and after busy times.
const FIRST: Duration = Duration::from_secs(5);
const EVERY: Duration = Duration::from_mins(10);

/// Runs until the program ends.
pub fn keep_small() {
    tokio::spawn(async {
        tokio::time::sleep(FIRST).await;
        loop {
            tokio::task::spawn_blocking(give_back).await.ok();
            tokio::time::sleep(EVERY).await;
        }
    });
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn give_back() {
    // SAFETY: it takes no pointer, and glibc allows it at any time from any thread.
    unsafe { libc::malloc_trim(0) };
}

/// Only glibc needs it.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn give_back() {}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use super::*;

    fn in_use_kb() -> usize {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|line| line.starts_with("RssAnon:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    #[test]
    fn freed_memory_goes_back_although_small_parts_stay() {
        let mut all: Vec<Box<[u8]>> = (0..400_000).map(|_| vec![1; 100].into()).collect();
        let mut at = 0;
        all.retain(|_| {
            at += 1;
            at % 1000 == 0
        });
        let before = in_use_kb();

        give_back();

        let after = in_use_kb();
        assert!(after + 30_000 < before, "{before} kB before, {after} kB after");
        assert!(all.iter().all(|part| part[..] == [1; 100]));
    }
}
