//! Features that are built, but that a release may leave out until they have passed their test.
//!
//! To switch one off, add it to [`OFF`]. Then nothing new starts with it, the dashboard hides it and
//! the AI tools do not offer it. What already runs goes on, and every way out of it still works.
//!
//! An action names what it needs in [`Action::needs_feature`](crate::Action::needs_feature).

use std::collections::BTreeSet;

use podnest_core::{Error, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What this version leaves out, such as `&[Feature::MoveData, Feature::RentServer]`.
///
/// Write a feature that is off as "planned" in `docs/status.md` and on the website, too.
const OFF: &[Feature] = &[];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// Moving an app that keeps no data to another server.
    MoveApp,
    /// The same for what keeps data: databases, Compose projects, one-click services, and apps with
    /// a volume.
    MoveData,
    /// One app on several servers.
    SeveralServers,
    /// The firewall, SSH without passwords, and Fail2ban.
    ServerProtection,
    #[serde(rename = "crowdsec")]
    CrowdSec,
    /// The updates of a server's own programs.
    SystemUpdates,
    /// Ordering a server from a cloud.
    RentServer,
}

impl Feature {
    /// Every one of them. A test compares it with the list in the API's description.
    pub const ALL: [Self; 7] = [
        Self::MoveApp,
        Self::MoveData,
        Self::SeveralServers,
        Self::ServerProtection,
        Self::CrowdSec,
        Self::SystemUpdates,
        Self::RentServer,
    ];

    /// Starts the sentence "… is planned."
    fn what(self) -> &'static str {
        match self {
            Self::MoveApp => "Moving an app to another server",
            Self::MoveData => "Moving something that keeps data to another server",
            Self::SeveralServers => "Running one app on several servers",
            Self::ServerProtection => "Switching on the firewall or Fail2ban of a server here",
            Self::CrowdSec => "Switching on CrowdSec here",
            Self::SystemUpdates => "Updating the programs of a server here",
            Self::RentServer => "Ordering a server from a cloud here",
        }
    }
}

/// Which features are off. It is a part of `Cx`, so that tests can try both.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Features(BTreeSet<Feature>);

impl Features {
    /// What this version has. Only for the program itself.
    pub fn released() -> Self {
        Self::without(OFF)
    }

    /// For tests, so that they do not depend on the release.
    pub fn all_on() -> Self {
        Self::default()
    }

    pub fn without(off: &[Feature]) -> Self {
        Self(off.iter().copied().collect())
    }

    pub fn has(&self, feature: Feature) -> bool {
        !self.0.contains(&feature)
    }

    pub fn off(&self) -> Vec<Feature> {
        self.0.iter().copied().collect()
    }

    /// Fails if none of these is on. With an empty list, nothing is needed.
    pub fn check(&self, any_of: &[Feature]) -> Result<()> {
        match any_of.first() {
            Some(first) if !any_of.iter().any(|feature| self.has(*feature)) => {
                Err(Error::Planned { what: first.what().to_owned() })
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_of_several_is_enough() {
        let features = Features::without(&[Feature::CrowdSec, Feature::RentServer]);
        assert!(features.check(&[]).is_ok());
        assert!(features.check(&[Feature::CrowdSec, Feature::SystemUpdates]).is_ok());
        let error = features.check(&[Feature::CrowdSec, Feature::RentServer]).unwrap_err();
        assert_eq!(error.code(), "planned");
        assert_eq!(features.off(), [Feature::CrowdSec, Feature::RentServer]);
    }

    #[test]
    fn a_person_reads_what_is_planned() {
        for feature in Feature::ALL {
            let features = Features::without(&[feature]);
            let text = features.check(&[feature]).unwrap_err().public_message();
            assert!(text.contains(feature.what()) && text.contains("planned"), "{text}");
            assert!(Features::all_on().check(&[feature]).is_ok());
        }
    }
}
