//! Copies the list of one-click services from the program into the database, where `web` reads it.

use std::collections::HashSet;

use podnest_actions::areas::templates::{Definition, check, template_id};
use podnest_core::{OrInternal, Result, new_id};
use podnest_db::{
    Db,
    entities::{settings, templates},
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, sea_query::OnConflict},
    values::Json,
};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Not loaded into memory until it is read.
pub const BUILT_IN: &str = include_str!(concat!(env!("OUT_DIR"), "/templates.jsonl"));

/// Holds what the list was made from, so that an unchanged one costs one small question.
const KEY: &str = "templates.catalog";

#[derive(Deserialize)]
struct Checked {
    checked_at: Option<String>,
    #[serde(flatten)]
    definition: Definition,
}

/// Makes the table hold exactly these templates. Installed services keep their own copy, so they do
/// not mind when one goes away. Returns whether anything had to be done.
pub async fn save(db: &Db, catalog: &str) -> Result<bool> {
    let fingerprint: String =
        Sha256::digest(catalog).iter().map(|byte| format!("{byte:02x}")).collect();
    let saved = settings::Entity::find().filter(settings::Column::Key.eq(KEY)).one(db.read());
    if saved.await?.and_then(|row| row.value).is_some_and(|value| value.0 == *fingerprint) {
        return Ok(false);
    }
    let rows = catalog.lines().map(row).collect::<Result<Vec<_>>>()?;
    let rows: Vec<_> = rows.into_iter().flatten().collect();
    let ids: HashSet<String> = rows.iter().map(|row| row.id.clone().unwrap()).collect();

    let tx = db.begin_write().await?;
    templates::Entity::delete_many()
        .filter(templates::Column::Id.is_not_in(ids))
        .exec(&*tx)
        .await?;
    use templates::Column::{
        CheckResult, CheckedAt, Definition as Text, License, Name, Source, Version,
    };
    let changed = [Name, Version, Source, License, Text, CheckedAt, CheckResult];
    for row in rows {
        templates::Entity::insert(row)
            .on_conflict(
                OnConflict::column(templates::Column::Id).update_columns(changed).to_owned(),
            )
            .exec_without_returning(&*tx)
            .await?;
    }
    settings::Entity::insert(settings::ActiveModel {
        id: Set(new_id("set")),
        key: Set(KEY.to_owned()),
        value: Set(Some(Json(json!(fingerprint)))),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(settings::Column::Key).update_column(settings::Column::Value).to_owned(),
    )
    .exec_without_returning(&*tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// `None` for one that asks for something no service gets, such as a folder of the server.
fn row(line: &str) -> Result<Option<templates::ActiveModel>> {
    let Checked { checked_at, definition } = serde_json::from_str(line).internal()?;
    if let Err(error) = check(&definition) {
        tracing::info!("the one-click service {} is not offered: {error}", definition.slug);
        return Ok(None);
    }
    let at = checked_at.and_then(|at| OffsetDateTime::parse(&at, &Rfc3339).ok());
    Ok(Some(templates::ActiveModel {
        id: Set(template_id(&definition.slug)),
        slug: Set(definition.slug.clone()),
        name: Set(definition.name.clone()),
        version: Set(definition.version.clone()),
        source: Set(definition.source.address()),
        license: Set(definition.source.license.clone()),
        definition: Set(serde_json::to_string(&definition).internal()?),
        checked_at: Set(at.map(|at| at.unix_timestamp() * 1000)),
        check_result: Set(Some("ok".to_owned())),
    }))
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use podnest_db::{sea_orm::QueryOrder, testing::both};

    use super::{super::collect::collect, *};

    fn add(folder: &Path, slug: &str, version: &str, needs: &[&str], check: serde_json::Value) {
        let own = folder.join("catalog").join(slug);
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(folder.join("checks")).unwrap();
        let template = json!({
            "slug": slug, "name": slug.to_uppercase(), "version": version, "needs": needs,
            "source": { "collection": "coolify", "path": "a.yaml", "commit": "c1", "license": "MIT" },
        });
        fs::write(own.join("template.json"), template.to_string()).unwrap();
        fs::write(own.join("compose.yaml"), "services:\n  a: { image: a }\n").unwrap();
        fs::write(folder.join("checks").join(format!("{slug}.json")), check.to_string()).unwrap();
    }

    fn ok(version: &str) -> serde_json::Value {
        json!({ "ok": true, "version": version, "checked_at": "2026-12-30T22:19:24.657Z" })
    }

    fn slugs(lines: &[impl AsRef<str>]) -> Vec<String> {
        lines.iter().map(|line| Definition::read(line.as_ref()).unwrap().slug).collect()
    }

    #[test]
    fn only_tested_templates_are_listed() {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path();
        add(at, "works", "1", &["ports"], ok("1"));
        add(at, "also", "2", &[], ok("2"));
        add(at, "broken", "1", &[], json!({ "ok": false, "version": "1" }));
        add(at, "changed-since", "2", &[], ok("1"));
        add(at, "powerful", "1", &["ports", "docker_socket"], ok("1"));
        fs::create_dir_all(at.join("catalog/untested")).unwrap();
        fs::write(at.join("checks/removed.json"), ok("1").to_string()).unwrap();
        assert_eq!(slugs(&collect(at).unwrap()), ["also", "works"]);
    }

    #[test]
    fn a_template_says_what_its_containers_used_together() {
        let folder = tempfile::tempdir().unwrap();
        let at = folder.path();
        let mut check = ok("1");
        add(at, "a-not-measured", "1", &[], check.clone());
        check["memory_mb"] = json!({ "app": 0 });
        add(at, "b-stopped", "1", &[], check.clone());
        check["memory_mb"] = json!({ "app": 1552, "db": 59 });
        add(at, "c-measured", "1", &[], check);
        let found = collect(at).unwrap();
        let uses = found.iter().map(|line| Definition::read(line).unwrap().uses_mb);
        assert_eq!(uses.collect::<Vec<_>>(), [None, None, Some(1611)]);
    }

    #[test]
    fn nearly_all_built_in_templates_can_be_installed() {
        let all = BUILT_IN.lines().count();
        let refused: Vec<_> =
            BUILT_IN.lines().filter(|line| row(line).unwrap().is_none()).collect();
        assert!(
            all >= 100 && refused.len() * 20 < all,
            "{all}, but not {}",
            slugs(&refused).join(" ")
        );
    }

    #[tokio::test]
    async fn the_table_follows_the_program() {
        both(|db| async move {
            let folder = tempfile::tempdir().unwrap();
            let at = folder.path();
            let list = async || {
                let rows = templates::Entity::find().order_by_asc(templates::Column::Id);
                let rows = rows.all(db.read()).await.unwrap();
                rows.into_iter().map(|row| (row.slug, row.version)).collect::<Vec<_>>()
            };
            let pair = |slug: &str, version: &str| (slug.to_owned(), version.to_owned());

            add(at, "one", "1", &[], ok("1"));
            add(at, "two", "1", &[], ok("1"));
            add(at, "refused", "1", &[], ok("1"));
            let compose = "services:\n  a: { image: a, privileged: true }\n";
            fs::write(at.join("catalog/refused/compose.yaml"), compose).unwrap();
            assert!(save(&db, &collect(at).unwrap().join("\n")).await.unwrap());
            assert!(!save(&db, &collect(at).unwrap().join("\n")).await.unwrap());
            assert_eq!(list().await, [pair("one", "1"), pair("two", "1")]);
            let row = templates::Entity::find().one(db.read()).await.unwrap().unwrap();
            assert_eq!(row.checked_at, Some(1_798_669_164_000));
            assert_eq!(row.source, "https://github.com/coollabsio/coolify/tree/c1/a.yaml");
            assert_eq!(
                Definition::read(&row.definition).unwrap().compose,
                "services:\n  a: { image: a }\n"
            );

            add(at, "one", "2", &[], ok("2"));
            add(at, "two", "1", &[], json!({ "ok": false }));
            assert!(save(&db, &collect(at).unwrap().join("\n")).await.unwrap());
            assert_eq!(list().await, [pair("one", "2")]);
        })
        .await;
    }
}
