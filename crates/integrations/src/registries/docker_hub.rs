//! Docker Hub: <https://docs.docker.com/security/access-tokens/>

use super::{
    DOCKER_HUB, ImageRegistry,
    plain::{ONLY_FOR, Plain},
};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "docker_hub",
        name: "Docker Hub",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "username",
                "User name",
                "Your Docker ID. For a token of an organization, the organization's name.",
            ),
            Field::secret(
                "password",
                "Access token",
                "Create one in Docker Hub under Account settings, Personal access tokens. It only \
                 needs to read.",
            ),
            ONLY_FOR,
        ],
        open: |settings| Ok(Box::new(Plain::new(DOCKER_HUB.into(), &settings)?)),
    }
}
