//! Removes people whose access to a team has ended, and tells the team before. Nobody gets in for
//! longer if this is late: see `podnest_actions::areas::teams::ends`.

use podnest_actions::areas::teams::ends;

use crate::work::Every;

inventory::submit! {
    Every {
        name: "access ends",
        seconds: 5 * 60,
        run: |engine| Box::pin(async move { ends::tidy(&engine.cx).await }),
    }
}
