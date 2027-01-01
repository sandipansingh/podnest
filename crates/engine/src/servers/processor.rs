//! Whether an image of one server starts on another. One that was made for another kind of processor
//! does not, and only says so when it is started.

use podnest_core::{Error, Result};

use crate::host::Host;

/// The kinds of both processors if they differ, such as `linux/amd64` and `linux/arm64`. Nothing if
/// one of them does not say.
pub(crate) async fn differ(here: &dyn Host, there: &dyn Host) -> Result<Option<(String, String)>> {
    let both = here.platform().await?.zip(there.platform().await?);
    Ok(both.filter(|(here, there)| here != there))
}

/// Fails if an image from `here` would not start `there`. `what` ends the error.
pub(crate) async fn check_same(here: &dyn Host, there: &dyn Host, what: &str) -> Result<()> {
    match differ(here, there).await? {
        None => Ok(()),
        Some((here, there)) => Err(Error::conflict(format!(
            "The servers have different kinds of processors: this one has {}, and the other one has \
             {}. {what}",
            chip(&here),
            chip(&there)
        ))),
    }
}

/// In words for a person.
pub(crate) fn chip(platform: &str) -> &str {
    match platform {
        "linux/amd64" => "Intel or AMD (amd64)",
        "linux/arm64" => "ARM (arm64)",
        "" => "an unknown one",
        other => other,
    }
}
