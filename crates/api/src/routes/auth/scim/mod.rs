//! People and groups that a company sends by itself (SCIM 2.0), and the tokens for it.
//!
//! Built from the standard: RFC 7643 says what a person and a group look like, and RFC 7644 how
//! they are sent. Everything below `/scim/v2` needs a token of one team and works only in that
//! team. The other routes are for the dashboard.

mod answer;
mod caller;
mod discovery;
mod filter;
mod groups;
mod people;
mod read;
mod tokens;

use crate::Routes;

pub fn routes() -> Routes {
    let routes = tokens::routes(Routes::new());
    let routes = people::routes(routes);
    let routes = groups::routes(routes);
    discovery::routes(routes)
}
