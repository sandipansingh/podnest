//! What a deploy hook may say about the deploy it starts. A message is always fine. Which version
//! runs is only up to hooks that a person allowed to choose it, so this is off by default.

use async_trait::async_trait;
use podnest_core::{Error, OrInternal, Result, new_id};
use podnest_db::{
    WriteTx,
    entities::{deploy_hooks, settings, sources},
    kinds::SourceKind,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, sea_query::Expr,
    },
    values::Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Action, Change, Cx, Ref, Risk, Target, Undo,
    areas::services::{Found, SourceSpec},
    register_action,
};

/// Each service with such hooks has a row in `settings` with this and its ID, which holds the IDs
/// of the hooks. `purge` removes it, because it ends in the ID. A deleted hook stays in it, so that
/// it is the same again after an undo.
const CHOOSERS: &str = "deploy_hook_choosers:";

/// The deploy hooks of a service that may choose the version.
pub async fn choosers(db: &impl ConnectionTrait, service_id: &str) -> Result<Vec<String>> {
    let row = settings::Entity::find()
        .filter(settings::Column::Key.eq(format!("{CHOOSERS}{service_id}")))
        .one(db)
        .await?;
    let ids = row.and_then(|row| row.value).map(|value| serde_json::from_value(value.0));
    Ok(ids.transpose().internal()?.unwrap_or_default())
}

/// Allows a deploy hook to choose the commit, or the tag of the image, or not any more.
#[derive(Debug, Serialize, Deserialize)]
pub struct LetHookChoose {
    pub id: String,
    pub may_choose: bool,
}

register_action!(LetHookChoose);

impl LetHookChoose {
    async fn hook(&self, tx: &WriteTx) -> Result<deploy_hooks::Model> {
        let row = deploy_hooks::Entity::find_by_id(&self.id).one(&**tx).await?;
        row.ok_or_else(|| Error::not_found("deploy hook"))
    }
}

fn shown(may_choose: bool) -> Value {
    json!({ "may_choose_the_version": may_choose })
}

#[async_trait]
impl Action for LetHookChoose {
    const NAME: &'static str = "deploy_hooks.let_choose";
    const PERMISSION: &'static str = "services.update";
    const RISK: Risk = Risk::Risky;
    type Output = Ref;

    async fn target(&self, tx: &WriteTx) -> Result<Target> {
        let hook = self.hook(tx).await?;
        let found = Found::find_active(&**tx, &hook.service_id).await?;
        Ok(found.place.target("deploy_hook", &hook.id))
    }

    /// The same as for doing it by hand: a deploy, and another image of a private registry.
    async fn needs(&self, tx: &WriteTx) -> Result<Vec<(String, Target)>> {
        if !self.may_choose {
            return Ok(Vec::new());
        }
        let mut needs = vec![("deploys.create".to_owned(), self.target(tx).await?)];
        let hook = self.hook(tx).await?;
        let found = Found::find_active(&**tx, &hook.service_id).await?;
        if let Some(source) = SourceSpec::find(&**tx, &hook.service_id).await? {
            needs.extend(source.needs(None, &found.place.project.team_id));
        }
        Ok(needs)
    }

    async fn preview(&self, tx: &WriteTx) -> Result<Change> {
        let hook = self.hook(tx).await?;
        let before = choosers(&**tx, &hook.service_id).await?.contains(&self.id);
        Ok(Change { before: shown(before), after: shown(self.may_choose), ..Default::default() })
    }

    async fn apply(&self, _: &Cx, tx: &WriteTx) -> Result<(Ref, Undo)> {
        let hook = self.hook(tx).await?;
        let mut ids = choosers(&**tx, &hook.service_id).await?;
        let undo = Undo::Run {
            action: Self::NAME,
            args: json!({ "id": self.id, "may_choose": ids.contains(&self.id) }),
            expects: shown(self.may_choose),
        };
        ids.retain(|id| *id != self.id);
        if self.may_choose {
            ids.push(self.id.clone());
        }
        let key = format!("{CHOOSERS}{}", hook.service_id);
        settings::Entity::delete_many().filter(settings::Column::Key.eq(&key)).exec(&**tx).await?;
        if !ids.is_empty() {
            settings::Entity::insert(settings::ActiveModel {
                id: Set(new_id("set")),
                key: Set(key),
                value: Set(Some(Json(json!(ids)))),
                ..Default::default()
            })
            .exec_without_returning(&**tx)
            .await?;
        }
        Ok((Ref { id: self.id.clone() }, undo))
    }
}

/// The name of an image without its tag and its digest, and the tag if it has one.
fn parts(image: &str) -> (&str, Option<&str>) {
    let image = image.split_once('@').map_or(image, |(image, _)| image);
    match image.rsplit_once(':') {
        // Otherwise it is the port of the registry.
        Some((name, tag)) if !tag.contains('/') => (name, Some(tag)),
        _ => (image, None),
    }
}

/// The tag that an app follows. `None` if it always runs the same image.
pub fn tag_of(image: &str) -> Option<&str> {
    (!image.contains('@')).then(|| parts(image).1.unwrap_or("latest"))
}

/// The same image with another tag. The name of the image always stays.
pub(super) fn with_tag(source: &SourceSpec, tag: &str) -> Result<SourceSpec> {
    let image = source.repo.as_deref().filter(|_| source.kind == SourceKind::Image);
    let Some(image) = image else {
        return Err(Error::invalid("tag", "Only an app that runs a finished image has a tag."));
    };
    let fine = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
    if tag.is_empty() || tag.len() > 128 || tag.starts_with(['.', '-']) || !tag.chars().all(fine) {
        return Err(Error::invalid("tag", "This is not the tag of an image, such as 1.4.2."));
    }
    Ok(SourceSpec { repo: Some(format!("{}:{tag}", parts(image).0)), ..source.clone() })
}

pub(super) async fn save_image(tx: &WriteTx, service_id: &str, source: &SourceSpec) -> Result<()> {
    sources::Entity::update_many()
        .col_expr(sources::Column::Repo, Expr::value(source.repo.clone()))
        .filter(sources::Column::ServiceId.eq(service_id))
        .exec(&**tx)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_never_changes_the_image() {
        let of = |image: &str, tag: &str| {
            let source =
                SourceSpec { repo: Some(image.into()), ..SourceSpec::of(SourceKind::Image) };
            with_tag(&source, tag).map(|source| source.repo.unwrap())
        };
        for (image, new) in [
            ("nginx", "nginx:v2"),
            ("acme/shop:v1", "acme/shop:v2"),
            ("registry.acme.com:5000/shop", "registry.acme.com:5000/shop:v2"),
            ("registry.acme.com:5000/shop:v1", "registry.acme.com:5000/shop:v2"),
            ("acme/shop:v1@sha256:abcd", "acme/shop:v2"),
        ] {
            assert_eq!(of(image, "v2").unwrap(), new);
        }
        let long = "a".repeat(129);
        for tag in ["", "a b", "evil/shop", "v2@sha256:abcd", "a:b", "-v", ".v", "ä", &long] {
            assert!(of("acme/shop:v1", tag).is_err(), "{tag}");
        }
        assert!(with_tag(&SourceSpec::of(SourceKind::Git), "v2").is_err());
    }

    #[test]
    fn an_app_follows_one_tag() {
        assert_eq!(tag_of("nginx"), Some("latest"));
        assert_eq!(tag_of("registry.acme.com:5000/shop"), Some("latest"));
        assert_eq!(tag_of("registry.acme.com:5000/shop:v1"), Some("v1"));
        assert_eq!(tag_of("acme/shop:v1@sha256:abcd"), None);
    }
}
