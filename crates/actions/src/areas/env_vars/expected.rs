//! Which env vars the code of an app wants to have, from the example file in its repository.
//!
//! Only the names are kept. The values are examples, and some people leave a real one in there.

use std::collections::BTreeSet;

use podnest_core::Result;
use podnest_db::{
    Db,
    entities::deploys,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder},
};
use serde::{Deserialize, Serialize};

/// The usual names of such a file. The first that is there counts.
pub const FILES: [&str; 4] = [".env.example", ".env.sample", ".env.template", ".env.dist"];

/// Nobody reads a longer list, and whoever can push writes it.
const MOST: usize = 200;
const LONGEST: usize = 200;

/// What a deploy found in its code. Without a file, both are empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expected {
    pub file: Option<String>,
    pub names: Vec<String>,
}

/// The names in the text of a `.env` file, as they stand there. A line that makes no sense is left
/// out, because this is only a hint.
pub fn names_in(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((name, value)) = line.split_once('=') else { continue };
        let name = name.trim();
        if !is_name(name) {
            continue;
        }
        if names.len() < MOST && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
        // The next lines can still belong to this value.
        let value = value.trim_start();
        if let Some(quote) = value.chars().next().filter(|first| ['"', '\'', '`'].contains(first))
            && !closes(&value[1..], quote)
        {
            let mut rest = lines.clone();
            if rest.any(|line| closes(line, quote)) {
                lines = rest;
            }
        }
    }
    names
}

fn is_name(name: &str) -> bool {
    name.len() <= LONGEST
        && name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn closes(text: &str, quote: char) -> bool {
    let mut escaped = false;
    text.chars().any(|c| {
        let closes = c == quote && !escaped;
        escaped = quote == '"' && c == '\\' && !escaped;
        closes
    })
}

/// What the newest version whose code was read expects, without what is set or comes from Podnest.
pub async fn missing(db: &Db, service_id: &str, set: &BTreeSet<&str>) -> Result<Expected> {
    let row = deploys::Entity::find()
        .filter(deploys::Column::ServiceId.eq(service_id))
        .filter(deploys::Column::ExpectedEnv.is_not_null())
        .order_by_desc(deploys::Column::Number)
        .one(db.read())
        .await?;
    let found = row.and_then(|row| row.expected_env);
    let mut found: Expected =
        found.and_then(|found| serde_json::from_value(found.0).ok()).unwrap_or_default();
    found.names.retain(|name| !set.contains(name.as_str()) && !is_given(name));
    Ok(found)
}

/// Podnest or the image sets these, so nobody has to.
fn is_given(name: &str) -> bool {
    ["PORT", "NODE_ENV"].contains(&name) || name.starts_with("PODNEST_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_names_are_read() {
        let text = "# Copy this to .env\r\n\nDATABASE_URL=postgres://localhost/shop\r\n\
                    export API_KEY = \"hunter2\"\nEMPTY=\n#OFF=1\nAPI_KEY=again\n\
                    KEY=\"-----BEGIN\nINSIDE=1\nsay \\\" END\"\nAFTER='it'\n\
                    1ST=x\nwith space=x\nno value\n=x\nQUOTE=\"never closed\nLAST=1";
        let names = ["DATABASE_URL", "API_KEY", "EMPTY", "KEY", "AFTER", "QUOTE", "LAST"];
        assert_eq!(names_in(text), names);
    }

    #[test]
    fn a_stranger_cannot_fill_the_database() {
        let many: String = (0..10_000).map(|n| format!("NAME_{n}=\n")).collect();
        assert_eq!(names_in(&many).len(), MOST);
        assert_eq!(names_in(&format!("{}=1", "A".repeat(LONGEST + 1))), [""; 0]);
    }
}
