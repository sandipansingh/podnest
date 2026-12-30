//! Alone in its own program, because it counts every byte the program holds.
//! The two tests must not run at once, so each one takes `ALONE` first.

mod monitoring_common;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Mutex,
        atomic::{AtomicIsize, Ordering},
    },
    time::Duration,
};

use monitoring_common::Install;
use podnest_db::{
    Db,
    testing::{both, both_urls},
};

struct Counting;

static HELD: AtomicIsize = AtomicIsize::new(0);

// SAFETY: Everything is passed on to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        HELD.fetch_add(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn held() -> isize {
    HELD.load(Ordering::Relaxed)
}

async fn minutes(install: &Install, count: usize) -> isize {
    for _ in 0..count {
        install.minute().await;
    }
    held()
}

#[tokio::test]
async fn it_does_not_grow_while_it_is_off() {
    let _alone = ALONE.lock().await;
    both(async |db| {
        let install = Install::new(db).await;
        install.switch(false).await;
        let mut before = minutes(&install, 20).await;
        // A leak grows every time. A new connection to the database, which a busy machine may open
        // at any moment, grows once, and there are only a few of them.
        let mut grew = Vec::new();
        while grew.last().is_none_or(|bytes| *bytes > 0) {
            assert!(grew.len() < 30, "it grows while it is off: {grew:?}");
            let after = minutes(&install, 20).await;
            grew.push(after - before);
            before = after;
        }
    })
    .await;
}

/// Runs a whole install, takes it down again and returns what is still held after each database.
///
/// Its database connections are gone by then. While they are open, they keep every statement they
/// have seen, and that would count as monitoring's memory.
async fn left_after(enabled: bool) -> Vec<isize> {
    let left = Mutex::new(Vec::new());
    both_urls(async |url| {
        let install = Install::new(Db::connect(&url).await.unwrap()).await;
        install.switch(enabled).await;
        minutes(&install, 20).await;
        install.switch(false).await;
        minutes(&install, 1).await;
        drop(install);
        // Connections close in the background.
        let mut now = held();
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if now == held() {
                break;
            }
            now = held();
        }
        left.lock().unwrap().push(now);
    })
    .await;
    left.into_inner().unwrap()
}

#[tokio::test]
async fn nothing_stays_after_it_is_switched_off() {
    let _alone = ALONE.lock().await;
    // Libraries set up a few things on first use, and keep them.
    drop(reqwest::get("https://127.0.0.1:1").await);
    left_after(false).await;
    let never_on = left_after(false).await;
    let was_on = left_after(true).await;
    for (never_on, was_on) in never_on.iter().zip(&was_on) {
        // The client for the site checks alone takes about 150 KB.
        assert!(was_on - never_on < 16 * 1024, "{} bytes stayed", was_on - never_on);
    }
}
