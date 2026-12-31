//! Which values are taken out of a container's log before it is saved, shown or sent.

use std::collections::BTreeMap;

use podnest_actions::{
    Cx,
    areas::deploys::{hidden_of_deploy, hidden_of_service},
};
use podnest_core::{Error, Result};

pub use podnest_actions::areas::deploys::Hidden;

use crate::deploy::{DEPLOY, SERVICE};

/// After an error, the lines of this container must not be shown.
///
/// The values of a deploy never change. The password of a database can, so ask again for it.
pub async fn of_container(cx: &Cx, labels: &BTreeMap<String, String>) -> Result<Hidden> {
    match (labels.get(DEPLOY), labels.get(SERVICE)) {
        (Some(deploy), _) => hidden_of_deploy(cx, deploy).await,
        (None, Some(service)) => hidden_of_service(cx, service).await,
        (None, None) => Err(Error::not_found("service")),
    }
}
