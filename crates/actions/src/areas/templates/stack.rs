//! From a template to what `areas::compose` can run.

use podnest_core::{Error, Result, Secret};
use podnest_db::{
    WriteTx,
    entities::templates,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};

use super::{Definition, Fill, Make, Values, Variable, WebPort, own};
use crate::areas::compose::{Checked, Shares, Stack, Web, page_addresses};

/// The newest version in the list. The list has only what was started and tested.
///
/// `team_id` is the team it is for: another one's own templates do not exist for it.
pub(super) async fn newest(tx: &WriteTx, team_id: &str, slug: &str) -> Result<Definition> {
    if own::is_own(slug) {
        return own::of_team(tx, team_id, slug).await;
    }
    let row = templates::Entity::find().filter(templates::Column::Slug.eq(slug)).one(&**tx).await?;
    Definition::read(&row.ok_or_else(|| Error::not_found("template"))?.definition)
}

/// The page at the start of the address that this one has a path of.
fn main_of<'a>(template: &'a Definition, web: &WebPort) -> Option<&'a WebPort> {
    let other = |main: &&WebPort| (&main.service, main.port) != (&web.service, web.port);
    let start = |main: &&WebPort| main.domain == web.domain && main.path == "/";
    let has_path = web.path != "/" && !web.domain.is_empty();
    template.web.iter().filter(|_| has_path).find(|main| start(main) && other(main))
}

/// The pages of a template, each once. Those with an address of their own come first, because the
/// first one gets the short address.
pub(super) fn pages(template: &Definition) -> Vec<Web> {
    let mut pages: Vec<Web> = Vec::new();
    for web in &template.web {
        if !pages.iter().any(|page| page.service == web.service && page.port == web.port) {
            let page = Web::new(&web.service, web.port);
            let main = main_of(template, web);
            let shares = main.map(|main| Shares {
                service: main.service.clone(),
                port: main.port,
                strip: web.strip,
            });
            pages.push(Web { path: web.path.clone(), shares, ..page });
        }
    }
    pages.sort_by_key(|page| page.shares.is_some());
    pages
}

pub(super) struct Filled {
    pub stack: Stack,
    /// Where visitors reach it, the most important one first.
    pub addresses: Vec<String>,
}

/// What a service gets on top of its template.
pub(super) struct Own<'a> {
    pub slug: &'a str,
    pub apps_domain: Option<&'a str>,
    pub seed: &'a Secret,
    pub now_ms: i64,
    pub given: &'a Values,
    pub kept: &'a Values,
}

pub(super) fn fill(template: &Definition, own: &Own) -> Result<Filled> {
    let pages = pages(template);
    let mut addresses = Vec::new();
    if !pages.is_empty() {
        let apps_domain = own.apps_domain.ok_or_else(|| {
            Error::conflict(
                "This service needs a web address, and Podnest has no domain for its apps yet.",
            )
        })?;
        for address in page_addresses(own.slug, apps_domain, &pages) {
            let address = address.ok_or_else(|| {
                let message = "Choose another name. This one gives a web address that cannot work.";
                Error::invalid("name", message)
            })?;
            addresses.push(address);
        }
    }
    let domain = |name: &str| {
        let web = template.web.iter().find(|web| web.domain == name);
        let page = web.map(|web| main_of(template, web).unwrap_or(web)).and_then(|web| {
            pages.iter().position(|page| page.service == web.service && page.port == web.port)
        });
        addresses.get(page.unwrap_or(0)).cloned().unwrap_or_default()
    };
    let Own { seed, now_ms, given, kept, .. } = *own;
    let made = Fill { seed, now_ms, domain: &domain, given, kept }.render(template)?;
    let mut stack = Stack::new(&*template.compose);
    stack.env = made.env;
    stack.files = made.files;
    stack.web = pages;
    stack.memory_mb = template.memory_mb.unwrap_or(stack.memory_mb);
    stack.timeout_seconds = template.timeout_seconds.unwrap_or(stack.timeout_seconds);
    stack.open_ports = template.needs.iter().any(|need| need == "ports");
    Ok(Filled { stack, addresses })
}

/// Whether an env var may not be shown again.
pub(super) fn is_secret(template: &Definition, variable: &Variable) -> bool {
    match variable.make {
        // Its author may have given it any name. In a Compose project, all of them are secret.
        Some(Make::Input) if template.is_own() => true,
        Some(
            Make::Domain | Make::Port | Make::Username | Make::Email | Make::Timestamp | Make::Uuid,
        ) => false,
        Some(Make::Input) => variable.looks_secret(),
        Some(_) => true,
        // It may hold a password of another one, as an address of a database does.
        None => {
            variable.looks_secret()
                || variable.value.as_ref().is_some_and(|value| value.contains("${"))
        }
    }
}

/// Whether a person may need this value to sign in for the first time.
pub(super) fn is_for_sign_in(variable: &Variable) -> bool {
    use Make::*;
    matches!(
        variable.make,
        Some(Password | String | Symbols | Lowercase | Base64 | Hex | Username | Email)
    )
}

/// Whether Podnest can run it, whatever people fill in. Some ask for a power that no service gets.
pub fn check(template: &Definition) -> Result<()> {
    sample(template).map(drop)
}

/// Whether it has volumes or folders, so that there is something to back up.
pub fn keeps_data(template: &Definition) -> bool {
    sample(template).is_ok_and(|checked| !checked.data.is_empty())
}

fn sample(template: &Definition) -> Result<Checked> {
    let asked = template.variables.iter().filter(|v| v.is_input() && v.required);
    let given = asked.map(|variable| (variable.name.clone(), Secret::from("x"))).collect();
    let own = Own {
        slug: "service",
        apps_domain: Some("example.com"),
        seed: &Secret::from("seed"),
        now_ms: 0,
        given: &given,
        kept: &Values::new(),
    };
    fill(template, &own)?.stack.check()
}
