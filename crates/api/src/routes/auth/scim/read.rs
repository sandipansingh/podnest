//! People and groups as the standard writes them.

use std::collections::{HashMap, HashSet};

use podnest_core::Error;
use podnest_db::{
    entities::{members, scim_group_members, scim_groups, scim_users},
    sea_orm::{
        ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
        QueryTrait,
    },
};
use serde_json::{Map, Value, json};

use super::answer::{ScimError, Wanted, location};
use crate::AppState;

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// Adds an attribute only if it has a value, as the standard asks.
fn put(resource: &mut Map<String, Value>, name: &str, value: &Option<String>) {
    if let Some(value) = value {
        resource.insert(name.to_owned(), json!(value));
    }
}

pub async fn people(
    state: &AppState,
    team_id: &str,
    rows: Vec<scim_users::Model>,
    wanted: &Wanted,
) -> Result<Vec<Value>, ScimError> {
    let db = state.cx.db.read();
    let user_ids = rows.iter().map(|row| row.user_id.as_str());
    let active: Vec<String> = members::Entity::find()
        .select_only()
        .column(members::Column::UserId)
        .filter(members::Column::TeamId.eq(team_id))
        .filter(members::Column::UserId.is_in(user_ids))
        .into_tuple()
        .all(db)
        .await?;
    let active: HashSet<String> = active.into_iter().collect();
    let groups =
        if wanted.has("groups") { groups_of(state, db, &rows).await? } else { HashMap::new() };

    Ok(rows
        .into_iter()
        .map(|row| {
            let mut person = map(json!({
                "schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
                "id": row.id,
                "userName": row.user_name,
                "active": active.contains(&row.user_id),
                "emails": [{ "value": row.email, "type": "work", "primary": true }],
                "groups": groups.get(&row.id).cloned().unwrap_or_default(),
                "meta": {
                    "resourceType": "User",
                    "location": location(state, &format!("/Users/{}", row.id)),
                },
            }));
            let mut name = Map::new();
            put(&mut name, "givenName", &row.given_name);
            put(&mut name, "familyName", &row.family_name);
            if !name.is_empty() {
                person.insert("name".to_owned(), Value::Object(name));
            }
            put(&mut person, "externalId", &row.external_id);
            put(&mut person, "displayName", &row.display_name);
            wanted.trim(person)
        })
        .collect())
}

async fn groups_of(
    state: &AppState,
    db: &DatabaseConnection,
    people: &[scim_users::Model],
) -> Result<HashMap<String, Vec<Value>>, ScimError> {
    let ids = people.iter().map(|person| person.id.as_str());
    let joined = scim_group_members::Entity::find()
        .filter(scim_group_members::Column::ScimUserId.is_in(ids))
        .all(db)
        .await?;
    let mut ids: Vec<&str> = joined.iter().map(|row| row.group_id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut names = HashMap::new();
    for ids in ids.chunks(500) {
        let ids = ids.iter().copied();
        let rows = scim_groups::Entity::find().filter(scim_groups::Column::Id.is_in(ids));
        names.extend(rows.all(db).await?.into_iter().map(|group| (group.id, group.name)));
    }
    let mut groups: HashMap<String, Vec<Value>> = HashMap::new();
    for row in joined {
        let group = json!({
            "value": row.group_id,
            "display": names.get(&row.group_id),
            "$ref": location(state, &format!("/Groups/{}", row.group_id)),
        });
        groups.entry(row.scim_user_id).or_default().push(group);
    }
    Ok(groups)
}

pub async fn one_person(
    state: &AppState,
    team_id: &str,
    id: &str,
    wanted: &Wanted,
) -> Result<Value, ScimError> {
    let row = scim_users::Entity::find_by_id(id)
        .filter(scim_users::Column::TeamId.eq(team_id))
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("user"))?;
    let mut found = people(state, team_id, vec![row], wanted).await?;
    Ok(found.pop().unwrap_or_default())
}

pub async fn group(
    state: &AppState,
    row: scim_groups::Model,
    wanted: &Wanted,
) -> Result<Value, ScimError> {
    let mut group = map(json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:Group"],
        "id": row.id,
        "displayName": row.name,
        "meta": {
            "resourceType": "Group",
            "location": location(state, &format!("/Groups/{}", row.id)),
        },
    }));
    put(&mut group, "externalId", &row.external_id);
    // A big group has thousands of people, so they are only read if someone wants them.
    if wanted.has("members") {
        let joined = scim_group_members::Entity::find()
            .select_only()
            .column(scim_group_members::Column::ScimUserId)
            .filter(scim_group_members::Column::GroupId.eq(row.id.as_str()))
            .into_query();
        let people = scim_users::Entity::find()
            .filter(scim_users::Column::Id.in_subquery(joined))
            .order_by_asc(scim_users::Column::Id)
            .all(state.cx.db.read())
            .await?;
        let people = people.into_iter().map(|person| {
            json!({
                "value": person.id,
                "display": person.display_name.unwrap_or(person.user_name),
                "type": "User",
                "$ref": location(state, &format!("/Users/{}", person.id)),
            })
        });
        group.insert("members".to_owned(), people.collect());
    }
    Ok(wanted.trim(group))
}

pub async fn one_group(
    state: &AppState,
    team_id: &str,
    id: &str,
    wanted: &Wanted,
) -> Result<Value, ScimError> {
    let row = scim_groups::Entity::find_by_id(id)
        .filter(scim_groups::Column::TeamId.eq(team_id))
        .one(state.cx.db.read())
        .await?
        .ok_or_else(|| Error::not_found("group"))?;
    group(state, row, wanted).await
}
