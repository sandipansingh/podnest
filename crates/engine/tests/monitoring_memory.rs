//! Alone in its own program, because it counts every byte the program holds.

mod monitoring_common;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicIsize, Ordering},
};

use monitoring_common::Install;
use podnest_db::testing::both;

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

/// What a few statements kept by a database connection may take. The client for the site checks
/// alone takes several times as much.
const NOISE: isize = 64 * 1024;

async fn minutes(install: &Install, count: usize) -> isize {
    for _ in 0..count {
        install.minute().await;
    }
    // The stand-in remembers every request.
    monitoring_common::answer(&install.site, 200).await;
    HELD.load(Ordering::Relaxed)
}

#[tokio::test]
async fn monitoring_holds_no_memory_while_it_is_off() {
    both(async |db| {
        let install = Install::new(db).await;
        install.switch(false).await;
        let never_on = minutes(&install, 20).await;
        // A leak would grow every time. Something the database keeps for later grows once.
        let mut grew = Vec::new();
        let mut before = never_on;
        for _ in 0..4 {
            let after = minutes(&install, 20).await;
            grew.push(after - before);
            before = after;
        }
        assert!(grew.iter().any(|bytes| *bytes <= 0), "it grows while it is off: {grew:?}");

        install.switch(true).await;
        minutes(&install, 20).await;
        install.switch(false).await;
        let after = minutes(&install, 20).await;
        assert!(after - never_on < NOISE, "{} bytes stayed after it ran", after - never_on);
    })
    .await;
}
