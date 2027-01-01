//! GitHub's registry for images:
//! <https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry>

use super::{
    ImageRegistry,
    plain::{ONLY_FOR, Plain},
};
use crate::{Field, Label, Provider};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "github",
        name: "GitHub",
        label: Label::Experimental,
        fields: &[
            Field::text("username", "User name", "Your user name on GitHub."),
            Field::secret(
                "password",
                "Personal access token (classic)",
                "Create one on GitHub under Settings, Developer settings, with only the scope \
                 read:packages. GitHub's newer fine-grained tokens do not work for images.",
            ),
            ONLY_FOR,
        ],
        open: |settings| Ok(Box::new(Plain::new("ghcr.io".into(), &settings)?)),
    }
}
