//! The secrets of the exported environments, to find texts that hold one. People paste a password
//! into a start command, or into an address whose env var is not marked as secret.

use podnest_core::{OrInternal, Result, Secret};
use podnest_db::{
    entities::{databases, deploys, env_vars, services},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter},
};
use url::{Url, form_urlencoded};

use super::super::{
    databases::password_place, deploys::open_env, env_vars::open, environments::Place,
};
use crate::Cx;

/// Shorter ones are not looked for, or a secret "true" or "3000" would be found everywhere.
pub const SHORTEST: usize = 6;

/// It has no `Debug`, so that nobody logs it.
pub struct Known(Vec<Secret>);

impl Known {
    pub async fn find(cx: &Cx, places: &[Place]) -> Result<Self> {
        let db = cx.db.read();
        let environments = places.iter().map(|place| &place.environment.id);
        let services = services::Entity::find()
            .filter(services::Column::EnvironmentId.is_in(environments))
            .all(db)
            .await?;
        // IDs are never used twice, so the kind of the scope does not matter.
        let mut scopes: Vec<_> = services.iter().map(|service| service.id.as_str()).collect();
        for Place { environment, project } in places {
            scopes.extend([environment.id.as_str(), &project.id, &project.team_id]);
        }
        let vars = env_vars::Entity::find()
            .filter(env_vars::Column::ScopeId.is_in(scopes))
            .all(db)
            .await?;
        let mut known = vars
            .iter()
            .filter(|var| var.secret)
            .filter_map(|var| open(cx, var).transpose())
            .collect::<Result<Vec<Secret>>>()?;

        let ids = services.iter().map(|service| &service.id);
        let rows = databases::Entity::find()
            .filter(databases::Column::ServiceId.is_in(ids))
            .all(db)
            .await?;
        for row in rows {
            let place = password_place(&row.id);
            for sealed in [&row.password_sealed, &row.next_password_sealed].into_iter().flatten() {
                let password = cx.secrets.open(sealed.as_str(), &place)?;
                known.push(Secret::from(String::from_utf8(password).internal()?));
            }
        }
        // A start command is as old as its deploy, and may hold the value that a secret had then.
        let live = services.iter().filter_map(|service| service.live_deploy_id.as_ref());
        let live = deploys::Entity::find().filter(deploys::Column::Id.is_in(live)).all(db).await?;
        for deploy in live {
            let env = open_env(cx, &deploy)?;
            // One that was deleted since then counts as secret, because nothing says it was not.
            let is_open = |name: &str| {
                let mut same = vars.iter().filter(|var| var.name == name).peekable();
                same.peek().is_some() && same.all(|var| !var.secret)
            };
            let env = env.into_iter().filter(|(name, _)| !is_open(name));
            known.extend(env.map(|(_, var)| var.value));
        }
        Ok(Self::new(known))
    }

    fn new(secrets: impl IntoIterator<Item = Secret>) -> Self {
        let mut parts = Vec::new();
        for secret in secrets {
            let whole = secret.expose();
            // An address with a password in it is often taken apart.
            let password = Url::parse(whole).ok().and_then(|url| url.password().map(str::to_owned));
            // Only a part of a long key may be somewhere, or its line breaks written as `\n`.
            for part in whole.lines().chain(password.as_deref()) {
                let part = part.trim();
                for form in [part.to_owned(), decoded(part, false), in_json(part)] {
                    if form.len() >= SHORTEST {
                        parts.push(form);
                    }
                }
            }
        }
        parts.sort_unstable();
        parts.dedup();
        Self(parts.into_iter().map(Secret::from).collect())
    }

    /// Whether the text holds a secret, as it is or written for an address or for JSON.
    pub fn is_in(&self, text: &str) -> bool {
        let texts = [text.to_owned(), decoded(text, false), decoded(text, true)];
        self.0.iter().any(|secret| texts.iter().any(|text| text.contains(secret.expose())))
    }
}

/// Turns `%41` into `A`, and if wanted `+` into a space.
fn decoded(text: &str, plus: bool) -> String {
    let mut whole = text.replace('&', "%26");
    if !plus {
        whole = whole.replace('+', "%2B");
    }
    // The `=` in front makes all of it a value.
    let whole = format!("={whole}");
    form_urlencoded::parse(whole.as_bytes()).map(|(_, value)| value.into_owned()).collect()
}

fn in_json(text: &str) -> String {
    let quoted = serde_json::Value::from(text).to_string();
    quoted[1..quoted.len() - 1].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_found_however_it_is_written() {
        let known = |secret: &str| Known::new([Secret::from(secret)]);
        let odd = known("p@ss \"w+rd&=1");
        for text in [
            "run --password 'p@ss \"w+rd&=1' now",
            "postgres://app:p%40ss%20%22w%2Brd%26%3D1@db/app",
            // Only a part of it is encoded, or with small letters.
            "postgres://app:p%40ss \"w%2brd&=1@db/app",
            "?key=p%40ss+%22w%2Brd%26%3D1",
            r#"{"key":"p@ss \"w+rd&=1"}"#,
        ] {
            assert!(odd.is_in(text), "{text}");
        }
        assert!(!odd.is_in("p@ss"));
        // The password of a secret address, and one line of a secret key.
        let address = known("postgres://app:s3cr%2Bt!@db/app");
        assert!(address.is_in("PGPASSWORD=s3cr+t! psql") && address.is_in("s3cr%2Bt!"));
        assert!(known("BEGIN KEY\nabcdef123\nEND KEY").is_in("key: abcdef123"));
        // Else hardly any text could be shown.
        assert!(!known("").is_in("") && !known("true").is_in("true"));
    }
}
