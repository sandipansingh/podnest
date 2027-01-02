//! GitLab's registry for images, on gitlab.com or a server of one's own:
//! <https://docs.gitlab.com/user/packages/container_registry/authenticate_with_container_registry/>

use super::{
    ImageRegistry,
    plain::{ONLY_FOR, Plain, address},
};
use crate::{Field, Label, Provider, Settings};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "gitlab",
        name: "GitLab",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "address",
                "Address",
                "Only for your own GitLab server. It is what the names of your images start with, \
                 such as registry.example.com.",
            )
            .optional(),
            Field::text(
                "username",
                "User name",
                "Your user name on GitLab, or the one that a deploy token has. For a token of a \
                 project or group, any word.",
            ),
            Field::secret(
                "password",
                "Token",
                "A personal, project, group or deploy token with only the scope read_registry.",
            ),
            ONLY_FOR,
        ],
        open: |settings| Ok(Box::new(open(&settings)?)),
    }
}

fn open(settings: &Settings) -> podnest_core::Result<Plain> {
    let own = settings.contains_key("address").then(|| address(settings, "address"));
    Plain::new(own.unwrap_or_else(|| Ok("registry.gitlab.com".into()))?, settings)
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::*;

    #[test]
    fn an_own_server_has_its_own_address() {
        let address = |more: Option<&str>| {
            let mut settings = Settings::from([
                ("username".into(), Secret::from("dana")),
                ("password".into(), Secret::from("hunter2")),
            ]);
            if let Some(address) = more {
                settings.insert("address".into(), Secret::from(address));
            }
            crate::open::<dyn ImageRegistry>("gitlab", settings).unwrap().address().to_owned()
        };
        assert_eq!(address(None), "registry.gitlab.com");
        assert_eq!(address(Some("https://registry.example.com")), "registry.example.com");
    }
}
