//! One-click services: the list of them, and updates that go back by themselves.

mod catalog;
#[cfg(test)]
mod collect;
mod copies;
mod start;

pub use copies::Copies;

use crate::work::Every;

inventory::submit! {
    // The list only changes with the program, so this does its work on the first start.
    Every {
        name: "templates.catalog",
        seconds: 24 * 60 * 60,
        run: |engine| Box::pin(async move {
            catalog::save(&engine.cx.db, catalog::BUILT_IN).await.map(drop)
        }),
    }
}
