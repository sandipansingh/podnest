use async_trait::async_trait;
use podnest_core::{Error, Result};
use podnest_db::{
    WriteTx,
    entities::domains,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Definition, TemplateSettings, UpdateTemplateService,
    bin::find,
    stack::pages,
    update::{AddressOf, NewAddress, template_of},
};
use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::{
        compose::page_addresses,
        domains::ACTIVE,
        services::{Found, free_domain},
    },
    register_action,
};

/// Makes a one-click service use this domain in its links and sign-ins, and starts it again. Later
/// updates keep it. Its address from Podnest still leads to it, and can become the main one again.
#[derive(Serialize, Deserialize)]
pub struct ChangeTemplateAddress {
    pub id: String,
    /// A domain of the service, or one of its addresses from Podnest.
    host: String,
    /// What an undo puts back. That may be no domain of the service any more.
    #[serde(default)]
    back: Option<NewAddress>,
    /// `Config::apps_domain`, which only the caller knows.
    pub apps_domain: Option<String>,
}

register_action!(ChangeTemplateAddress);

/// What the plan and the record say. Both can be read by people who may not see secrets.
fn describe(found: &Found, address: &AddressOf) -> Value {
    let address = match address {
        AddressOf::Podnest => None,
        AddressOf::Domain(host) => Some(host.as_str()),
        AddressOf::Typed(_) => Some("typed under Env vars"),
    };
    json!({ "name": found.service.name, "main_address": address })
}

/// The address before a change, without the value that somebody typed.
fn now_of(settings: &TemplateSettings, variable: &str) -> AddressOf {
    match settings.main_addresses.get(variable) {
        Some(host) => AddressOf::Domain(host.clone()),
        None if settings.own.contains(variable) => AddressOf::Typed("".into()),
        None => AddressOf::Podnest,
    }
}

impl ChangeTemplateAddress {
    pub fn new(id: impl Into<String>, host: &str) -> Self {
        let host = host.trim().to_lowercase();
        Self { id: id.into(), host, back: None, apps_domain: None }
    }

    /// The env var that holds the address of the page this host leads to, and its new value.
    async fn new_address(
        &self,
        tx: &WriteTx,
        found: &Found,
        template: &Definition,
    ) -> Result<NewAddress> {
        if let Some(back) = &self.back {
            return Ok(back.clone());
        }
        let pages = pages(template);
        let ours = free_domain(self.apps_domain.as_deref(), &found.service.server_id)
            .map(|domain| page_addresses(&found.service.slug, domain, &pages))
            .unwrap_or_default();
        let ours = ours.iter().position(|own| own.as_ref() == Some(&self.host));
        let page = match ours {
            Some(n) => pages.get(n),
            None => {
                let own = self.own_domain(tx).await?;
                // The same order as in `engine`, which sends the visitors of a domain.
                let has_port = |port: u16| own.port == Some(i64::from(port));
                let chosen = own.service.as_ref().and_then(|name| {
                    let right = |port| own.port.is_none() || has_port(port);
                    pages.iter().find(|page| page.service == *name && right(page.port))
                });
                chosen.or_else(|| pages.iter().find(|page| has_port(page.port))).or(pages.first())
            }
        };
        let web = page.and_then(|page| {
            template.web.iter().find(|web| web.service == page.service && web.port == page.port)
        });
        let web = web.filter(|web| template.keeps_address(web)).ok_or_else(|| {
            Error::conflict(
                "This service does not use its address by itself, so there is nothing to change. \
                 The domain leads to it already.",
            )
        })?;
        let variable = web.domain.clone();
        let to = match ours {
            Some(_) => AddressOf::Podnest,
            None => AddressOf::Domain(self.host.clone()),
        };
        Ok(NewAddress { variable, to })
    }

    async fn own_domain(&self, tx: &WriteTx) -> Result<domains::Model> {
        let own = domains::Entity::find()
            .filter(domains::Column::ServiceId.eq(&self.id))
            .filter(domains::Column::Host.eq(&self.host))
            .one(&**tx)
            .await?
            .ok_or_else(|| Error::invalid("host", "Add this domain to the service first."))?;
        if own.redirect_to.is_some() || own.path != "/" || own.host.starts_with('*') {
            let message = "The main address is one name that leads to the whole service.";
            return Err(Error::invalid("host", message));
        }
        // Before that, links and sign-ins would lead to an address that does not answer.
        if own.status != ACTIVE {
            let message = format!("{} does not lead here yet. Wait until it does.", self.host);
            return Err(Error::conflict(message));
        }
        Ok(own)
    }
}

#[async_trait]
impl Action for ChangeTemplateAddress {
    const NAME: &'static str = "templates.change_address";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        Ok(find(tx, &self.id, false).await?.target())
    }

    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        let mut needs = UpdateTemplateService::needs_of(tx, &self.id).await?;
        needs.push(("env_vars.update".to_owned(), self.target(tx).await?));
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let found = find(tx, &self.id, false).await?;
        let template = template_of(tx, &found).await?;
        let new = self.new_address(tx, &found, &template).await?;
        let settings = TemplateSettings::of(&found.service)?;
        let now = now_of(&settings, &new.variable);
        if self.back.is_none() && now == new.to {
            return Err(Error::conflict(format!("{} is the main address already.", self.host)));
        }
        let update = UpdateTemplateService::preview_of(tx, &self.id, None).await?;
        let mut after = describe(&found, &new.to);
        for key in ["images", "open_ports"] {
            if let Some(value) = update.after.get(key) {
                after[key] = value.clone();
            }
        }
        let mut warnings = update.warnings;
        if found.service.version.as_ref() != Some(&template.version) {
            let version = &template.version;
            warnings
                .push(format!("It is also updated to {version}. An undo does not change that."));
        }
        warnings.push(
            "Whoever is signed in at the address from before may have to sign in again. What the \
             service already saved with that address stays as it is."
                .to_owned(),
        );
        Ok(Change { before: describe(&found, &now), after, warnings })
    }

    async fn apply(&self, cx: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let found = find(tx, &self.id, false).await?;
        let template = template_of(tx, &found).await?;
        let new = self.new_address(tx, &found, &template).await?;
        let expects = describe(&found, &new.to);
        let mut update = UpdateTemplateService::new(cx, &self.id);
        update.apps_domain.clone_from(&self.apps_domain);
        let back = update.start(cx, tx, Some(&new)).await?;
        let args = json!({
            "id": self.id,
            "host": "",
            "back": back,
            "apps_domain": self.apps_domain,
        });
        Ok((Ref { id: self.id.clone() }, Undo::Run { action: Self::NAME, args, expects }))
    }
}
