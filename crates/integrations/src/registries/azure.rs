//! Azure Container Registry:
//! <https://learn.microsoft.com/en-us/azure/container-registry/container-registry-authentication>

use podnest_core::{Error, Result};

use super::{
    ImageRegistry,
    plain::{ONLY_FOR, Plain, address},
};
use crate::{Field, Label, Provider, Settings};

inventory::submit! {
    Provider::<dyn ImageRegistry> {
        id: "azure",
        name: "Azure",
        label: Label::Experimental,
        fields: &[
            Field::text(
                "address",
                "Login server",
                "The Azure portal shows it on the registry's first page, such as \
                 myshop.azurecr.io.",
            ),
            Field::text(
                "username",
                "User name",
                "The name of a token made under Repository permissions, Tokens, or the \
                 application ID of a service principal.",
            ),
            Field::secret(
                "password",
                "Password",
                "The password of that token or service principal. It only needs to read.",
            ),
            ONLY_FOR,
        ],
        open: |settings| Ok(Box::new(open(&settings)?)),
    }
}

fn open(settings: &Settings) -> Result<Plain> {
    let address = address(settings, "address")?;
    // The second one is Azure in China.
    if ![".azurecr.io", ".azurecr.cn"].iter().any(|end| address.ends_with(end)) {
        let message = "The login server of a registry at Azure looks like myshop.azurecr.io.";
        return Err(Error::invalid("address", message));
    }
    Plain::new(address, settings)
}

#[cfg(test)]
mod tests {
    use podnest_core::Secret;

    use super::*;

    #[test]
    fn only_an_address_of_azure_is_taken() {
        let open = |address: &str| {
            let values = [("address", address), ("username", "dana"), ("password", "hunter2")];
            let settings = values.map(|(id, value)| (id.to_owned(), Secret::from(value)));
            crate::open::<dyn ImageRegistry>("azure", Settings::from(settings))
        };
        for address in ["myshop.azurecr.io", "myshop-a1b2.azurecr.io", "myshop.azurecr.cn"] {
            assert_eq!(open(address).unwrap().address(), address);
        }
        for wrong in ["myshop", "azurecr.io.thief.example", "thief.example", "evilazurecr.io"] {
            let error = open(wrong).err().unwrap();
            assert!(
                matches!(&error, Error::Invalid { field, .. } if field == "address"),
                "{wrong}"
            );
        }
    }
}
