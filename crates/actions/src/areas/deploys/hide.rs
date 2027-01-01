//! Takes the values of env vars and passwords out of logs, before a line is saved, shown or sent.
//!
//! What it cannot do is written in `docs/design.md`, under "Secrets".

use std::{cmp::Reverse, sync::Arc};

use podnest_core::{Error, Result, Secret};
use podnest_db::{
    entities::{databases as rows, deploys, env_vars},
    sea_orm::{ColumnTrait, Condition, EntityTrait, QueryFilter},
};
use url::Url;

use super::{RUNNING, open_env, scopes};
use crate::{
    Cx,
    areas::{databases, env_vars::open, services::Found},
};

/// Shorter values stay. Hiding every "1" or "3000" would make a log unreadable.
const SHORTEST: usize = 8;
/// Unless they look like a password, with letters and something else.
const SHORTEST_PASSWORD: usize = 6;
/// Long enough, but words that every log is full of.
const COMMON: [&str; 6] =
    ["development", "localhost", "postgres", "postgresql", "production", "disabled"];

/// The values that must not be read in a log. A copy costs nothing.
#[derive(Clone, Default, PartialEq)]
pub struct Hidden(Arc<[String]>);

impl Hidden {
    pub fn new(values: impl IntoIterator<Item = Secret>) -> Self {
        let mut hidden = Vec::new();
        for value in values {
            let value = value.expose();
            // A line of a log holds no line break, so each line of a value is hidden by itself.
            for part in value.lines().map(str::trim).filter(|part| is_worth_hiding(part)) {
                add_forms(&mut hidden, part);
            }
            // Programs like to write down only a part of an address with a password in it.
            if let Some(password) = Url::parse(value).ok().as_ref().and_then(Url::password) {
                let plain = url::form_urlencoded::parse(
                    format!("p={}", password.replace('+', "%2B")).as_bytes(),
                )
                .next()
                .map(|(_, plain)| plain.into_owned());
                for part in plain.iter().map(String::as_str).chain([password]) {
                    if is_worth_hiding(part) {
                        add_forms(&mut hidden, part);
                    }
                }
            }
        }
        Self::sorted(hidden)
    }

    fn sorted(mut values: Vec<String>) -> Self {
        // The longest first, in case one value is a part of another.
        values.sort_by(|a, b| Reverse(a.len()).cmp(&Reverse(b.len())).then(a.cmp(b)));
        values.dedup();
        Self(values.into())
    }

    /// Hides the values of both. One after the other would not do: a value of the first can be the
    /// beginning of one of the second, and the rest of that one would stay.
    pub fn add(&mut self, more: &Self) {
        if more.0.iter().any(|value| !self.0.contains(value)) {
            *self = Self::sorted(self.0.iter().chain(more.0.iter()).cloned().collect());
        }
    }

    /// For one whole line. A value that is cut in two by the end of a line is not found.
    pub fn hide(&self, line: &str) -> String {
        self.0.iter().fold(line.to_owned(), |line, value| line.replace(value, "***"))
    }
}

fn is_worth_hiding(value: &str) -> bool {
    let like_a_password = value.chars().any(char::is_alphabetic)
        && value.chars().any(|letter| !letter.is_alphabetic());
    let shortest = if like_a_password { SHORTEST_PASSWORD } else { SHORTEST };
    value.len() >= shortest && !COMMON.contains(&value.to_lowercase().as_str())
}

/// As it is, inside JSON, and inside an address.
fn add_forms(hidden: &mut Vec<String>, value: &str) {
    if let Ok(json) = serde_json::to_string(value) {
        hidden.push(json[1..json.len() - 1].to_owned());
    }
    let encoded: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    hidden.push(encoded.replace('+', "%20"));
    hidden.push(encoded);
    hidden.push(value.to_owned());
}

/// The secret env vars that a deploy was started with. The address of a connected database can change
/// when it starts again, so ask again for each new container.
///
/// After an error of these two, the lines must not be shown.
pub async fn hidden_of_deploy(cx: &Cx, id: &str) -> Result<Hidden> {
    let row = deploys::Entity::find_by_id(id).one(cx.db.read()).await?;
    let env = open_env(cx, &row.ok_or_else(|| Error::not_found("deploy"))?)?;
    let secrets = env.into_values().filter(|value| value.secret);
    Ok(Hidden::new(secrets.map(|value| value.value)))
}

/// For a container without a deploy: the password of a database, and the next one while it is
/// changed, or else the secret env vars that the service has now and that its versions run with.
pub async fn hidden_of_service(cx: &Cx, id: &str) -> Result<Hidden> {
    let db = cx.db.read();
    let row = rows::Entity::find().filter(rows::Column::ServiceId.eq(id)).one(db).await?;
    let found = Found::find(db, id).await?;
    if let Some(row) = row {
        return Ok(Hidden::new(databases::in_logs(&cx.secrets, &found.service, &row)?));
    }
    let mut values = Vec::new();
    for (scope_type, scope_id) in scopes(&found) {
        let vars = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeType.eq(scope_type))
            .filter(env_vars::Column::ScopeId.eq(scope_id))
            .filter(env_vars::Column::Secret.eq(true));
        for var in vars.all(db).await? {
            values.extend(open(cx, &var)?);
        }
    }
    // What came from a secret store is only there.
    let versions = Condition::any()
        .add(deploys::Column::Id.eq(found.service.live_deploy_id.clone()))
        .add(deploys::Column::State.is_in(RUNNING));
    let versions =
        deploys::Entity::find().filter(deploys::Column::ServiceId.eq(id)).filter(versions);
    for version in versions.all(db).await? {
        let secrets = open_env(cx, &version)?.into_values().filter(|value| value.secret);
        values.extend(secrets.map(|value| value.value));
    }
    Ok(Hidden::new(values))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(values: &[&str]) -> Hidden {
        Hidden::new(values.iter().map(|value| Secret::from(*value)))
    }

    #[test]
    fn a_value_that_got_longer_is_hidden_whole() {
        let mut both = hidden(&["one-secret"]);
        both.add(&hidden(&["one-secret-and-tail"]));
        assert_eq!(both.hide("one-secret-and-tail one-secret"), "*** ***");
        let before = both.clone();
        both.add(&hidden(&["one-secret"]));
        assert!(both == before);
    }

    #[test]
    fn values_are_taken_out() {
        let log = hidden(&["hunter2-hunter2", "first line\nx\nhunter2-hunter2-more", "1"]);
        assert_eq!(log.hide("a hunter2-hunter2-more b"), "a *** b");
        assert_eq!(log.hide("hunter2-hunter2, first line, 1"), "***, ***, 1");
    }

    #[test]
    fn short_and_common_values_stay_readable() {
        let values = ["", " ", "true", "3000", "123456", "secret", "production", "LOCALHOST"];
        let line = "true 3000 123456 secret production LOCALHOST";
        assert_eq!(hidden(&values).hide(line), line);
        assert_eq!(hidden(&["hunter2"]).hide("key=hunter2"), "key=***");
        assert_eq!(hidden(&["abcdefgh"]).hide("key=abcdefgh"), "key=***");
    }

    #[test]
    fn other_ways_to_write_a_value_are_found() {
        let log = hidden(&["pa\"ss wo/rd"]);
        assert_eq!(log.hide(r#"{"key":"pa\"ss wo/rd"}"#), r#"{"key":"***"}"#);
        assert_eq!(log.hide("?key=pa%22ss%20wo%2Frd&"), "?key=***&");
        assert_eq!(log.hide("?key=pa%22ss+wo%2Frd&"), "?key=***&");
    }

    #[test]
    fn the_password_in_an_address_is_found_alone() {
        let log = hidden(&["postgres://shop:s3cr%2Bt!x@db:5432/shop"]);
        assert_eq!(log.hide("to postgres://shop:s3cr%2Bt!x@db:5432/shop"), "to ***");
        assert_eq!(log.hide("wrong password s3cr+t!x for shop"), "wrong password *** for shop");
        assert_eq!(log.hide("postgres://shop:s3cr%2Bt!x@other/"), "postgres://shop:***@other/");
    }
}
