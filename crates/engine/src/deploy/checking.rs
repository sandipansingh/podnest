//! Which deploys only wait for their app to answer now. The queue gives their places to others.
//!
//! This is only in memory. After a crash a deploy starts over, and then it needs its place again.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, MutexGuard},
};

/// What goes on in one deploy. Its copies on several servers wait on their own.
#[derive(Default)]
struct Parts {
    wait: u32,
    work: u32,
}

#[derive(Default)]
pub(crate) struct Checking(Mutex<HashMap<String, Parts>>);

impl Checking {
    /// The deploys of which every part only waits.
    pub(crate) fn all(&self) -> HashSet<String> {
        let open = self.open();
        let waits = open.iter().filter(|(_, parts)| parts.wait > 0 && parts.work == 0);
        waits.map(|(id, _)| id.clone()).collect()
    }

    /// Does `check`, which only waits. It counts as over also when it is dropped.
    pub(crate) async fn during<T>(&self, deploy_id: &str, check: impl Future<Output = T>) -> T {
        self.mark(deploy_id, |parts| &mut parts.wait, check).await
    }

    /// Does `work`, which needs the place of the deploy although another copy waits already.
    pub(crate) async fn besides<T>(&self, deploy_id: &str, work: impl Future<Output = T>) -> T {
        self.mark(deploy_id, |parts| &mut parts.work, work).await
    }

    async fn mark<T>(
        &self,
        deploy_id: &str,
        which: fn(&mut Parts) -> &mut u32,
        work: impl Future<Output = T>,
    ) -> T {
        *which(self.open().entry(deploy_id.to_owned()).or_default()) += 1;
        let _mark = Mark { all: self, deploy_id, which };
        work.await
    }

    fn open(&self) -> MutexGuard<'_, HashMap<String, Parts>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Mark<'a> {
    all: &'a Checking,
    deploy_id: &'a str,
    which: fn(&mut Parts) -> &mut u32,
}

impl Drop for Mark<'_> {
    fn drop(&mut self) {
        let mut open = self.all.open();
        if let Some(parts) = open.get_mut(self.deploy_id) {
            *(self.which)(parts) -= 1;
            if parts.wait + parts.work == 0 {
                open.remove(self.deploy_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use tokio::sync::oneshot;

    use super::*;

    #[test]
    fn it_only_waits_when_every_part_of_it_waits() {
        let checking = Checking::default();
        let (done, work) = oneshot::channel::<()>();
        let mut wait = Box::pin(checking.during("dep_1", std::future::pending::<()>()));
        assert!(checking.all().is_empty());
        assert!((&mut wait).now_or_never().is_none());
        assert_eq!(checking.all(), ["dep_1".to_owned()].into());
        let mut copy = Box::pin(checking.besides("dep_1", work));
        assert!((&mut copy).now_or_never().is_none());
        assert!(checking.all().is_empty());
        done.send(()).unwrap();
        assert!((&mut copy).now_or_never().is_some());
        assert_eq!(checking.all(), ["dep_1".to_owned()].into());
        // A deploy that is stopped is dropped.
        drop(wait);
        assert!(checking.all().is_empty() && checking.open().is_empty());
    }
}
