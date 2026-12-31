//! Which deploys only wait for their app to answer now. The queue gives their places to others.
//!
//! This is only in memory. After a crash a deploy starts over, and then it needs its place again.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, MutexGuard},
};

/// How many waits each deploy has open, because its copies on several servers wait on their own.
#[derive(Default)]
pub(crate) struct Checking(Mutex<HashMap<String, u32>>);

impl Checking {
    pub(crate) fn all(&self) -> HashSet<String> {
        self.open().keys().cloned().collect()
    }

    /// Does `work`, which only waits. It counts as over also when it is dropped.
    pub(crate) async fn during<T>(&self, deploy_id: &str, work: impl Future<Output = T>) -> T {
        *self.open().entry(deploy_id.to_owned()).or_default() += 1;
        let _mark = Mark { all: self, deploy_id };
        work.await
    }

    fn open(&self) -> MutexGuard<'_, HashMap<String, u32>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Mark<'a> {
    all: &'a Checking,
    deploy_id: &'a str,
}

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        let mut open = self.all.open();
        if let Some(count) = open.get_mut(self.deploy_id) {
            *count -= 1;
            if *count == 0 {
                open.remove(self.deploy_id);
            }
        }
    }
}
