//! One-click services: installing one from the catalog, and updating it.

mod definition;
mod render;

pub use definition::{Definition, File, Make, Origin, Variable, WebPort};
pub use render::{Fill, Rendered, Values};

/// The ID of a template's row. It starts with the name, so that a list in the order of the IDs is
/// also in the order of the names.
pub fn template_id(slug: &str) -> String {
    format!("tpl_{slug}")
}
