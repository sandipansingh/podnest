//! The login gate in front of apps. It has no routes of its own in `docs/api.md` yet.

use crate::Routes;

pub fn routes() -> Routes {
    Routes::new()
}
