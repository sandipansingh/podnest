//! `userName eq "bob@example.com"`, and the paths of a change, such as
//! `emails[type eq "work"].value`.

use serde_json::{Map, Value};

use super::answer::ScimError;

/// The attributes that every schema of the standard starts with.
const CORE: [&str; 2] =
    ["urn:ietf:params:scim:schemas:core:2.0:user:", "urn:ietf:params:scim:schemas:core:2.0:group:"];

/// One attribute, in lower case, because the standard does not tell upper and lower case apart.
#[derive(Debug, PartialEq, Eq)]
pub struct Path {
    pub name: String,
    /// What stands in `[…]`.
    pub filter: Option<String>,
    /// What stands after the dot.
    pub part: Option<String>,
}

impl Path {
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        // Never cut inside a letter: `get` answers nothing there.
        let core = CORE.iter().find(|core| {
            text.get(..core.len()).is_some_and(|start| start.eq_ignore_ascii_case(core))
        });
        let text = core.map_or(text, |core| &text[core.len()..]);
        // The name of another schema has dots of its own, and none of those are known here.
        if text.to_lowercase().starts_with("urn:") {
            return Self { name: text.to_lowercase(), filter: None, part: None };
        }
        let (name, filter, rest) = match (text.find('['), text.rfind(']')) {
            (Some(start), Some(end)) if start < end => {
                (&text[..start], Some(text[start + 1..end].to_owned()), &text[end + 1..])
            }
            _ => match text.find('.') {
                Some(dot) => (&text[..dot], None, &text[dot..]),
                None => (text, None, ""),
            },
        };
        let part = rest.strip_prefix('.').map(str::to_lowercase);
        Self { name: name.trim().to_lowercase(), filter, part }
    }
}

/// `a eq "b" and c eq "d"`. The standard has more, but this is what providers send.
pub fn parse(text: &str) -> Result<Vec<(Path, String)>, ScimError> {
    let wrong = || {
        ScimError::new(
            "invalidFilter",
            "Only filters such as userName eq \"bob\" work here, with \"and\" between them.",
        )
    };
    let mut clauses = Vec::new();
    let mut rest = text.trim();
    loop {
        let mut inside = false;
        let end = rest.find(|c: char| {
            inside = (inside || c == '[') && c != ']';
            c.is_whitespace() && !inside
        });
        let (path, after) = rest.split_at(end.ok_or_else(wrong)?);
        let after = keyword(after, "eq").ok_or_else(wrong)?;
        let mut values = serde_json::Deserializer::from_str(after).into_iter::<Value>();
        let Some(Ok(Value::String(value))) = values.next() else { return Err(wrong()) };
        let after = &after[values.byte_offset()..];
        clauses.push((Path::parse(path), value));
        if after.trim().is_empty() {
            return Ok(clauses);
        }
        rest = keyword(after, "and").ok_or_else(wrong)?;
    }
}

/// What follows the word, which has a space on both sides.
fn keyword<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let text = text.strip_prefix(char::is_whitespace)?.trim_start();
    let (found, rest) = text.split_at_checked(word.len())?;
    let rest = rest.strip_prefix(char::is_whitespace)?;
    found.eq_ignore_ascii_case(word).then(|| rest.trim_start())
}

/// The ID in `value eq "…"`, which is how a change names one person of a group.
pub fn single_value(filter: &str) -> Result<String, ScimError> {
    match parse(filter)?.pop() {
        Some((path, value)) if path.name == "value" && path.part.is_none() => Ok(value),
        _ => Err(ScimError::new("invalidPath", "Name a person as members[value eq \"…\"].")),
    }
}

pub fn parse_optional(text: Option<&str>) -> Result<Vec<(Path, String)>, ScimError> {
    text.map_or(Ok(Vec::new()), parse)
}

pub fn unknown(path: &Path) -> ScimError {
    let message = format!("Nothing can be found by {} here.", path.name);
    ScimError::new("invalidFilter", message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Add,
    Replace,
    Remove,
}

/// One step of a `PATCH`.
pub struct Operation {
    pub kind: Kind,
    /// Without one, the value holds the attributes by name.
    pub path: Option<Path>,
    pub value: Value,
}

pub fn operations(body: Value) -> Result<Vec<Operation>, ScimError> {
    let wrong = |message: &str| ScimError::new("invalidSyntax", message);
    let list = body["Operations"].as_array().or_else(|| body["operations"].as_array());
    let list = list.ok_or_else(|| wrong("The list Operations is missing."))?;
    let read = |one: &Value| {
        // Entra ID writes them with a capital letter.
        let kind = match one["op"].as_str().unwrap_or_default().to_lowercase().as_str() {
            "add" => Kind::Add,
            "replace" => Kind::Replace,
            "remove" => Kind::Remove,
            _ => return Err(wrong("op is add, replace or remove.")),
        };
        let path = one["path"].as_str().filter(|path| !path.trim().is_empty()).map(Path::parse);
        if path.is_none() && kind == Kind::Remove {
            return Err(ScimError::new("noTarget", "remove needs a path."));
        }
        Ok(Operation { kind, path, value: one["value"].clone() })
    };
    list.iter().map(read).collect()
}

pub fn object(value: &Value) -> Result<&Map<String, Value>, ScimError> {
    let wrong = || ScimError::new("invalidSyntax", "An object with attributes is needed here.");
    value.as_object().ok_or_else(wrong)
}

/// Never repeats the value, which may be a secret in the wrong field.
pub fn text(name: &str, value: &Value) -> Result<String, ScimError> {
    let wrong = || ScimError::new("invalidValue", format!("{name} must be a text."));
    value.as_str().map(str::to_owned).ok_or_else(wrong)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str, filter: Option<&str>, part: Option<&str>) -> Path {
        Path {
            name: name.to_owned(),
            filter: filter.map(str::to_owned),
            part: part.map(str::to_owned),
        }
    }

    #[test]
    fn paths_are_taken_apart() {
        assert_eq!(Path::parse("userName"), path("username", None, None));
        assert_eq!(Path::parse("name.givenName"), path("name", None, Some("givenname")));
        let work = path("emails", Some("type eq \"work\""), Some("value"));
        assert_eq!(Path::parse("emails[type eq \"work\"].value"), work);
        let core = "urn:ietf:params:scim:schemas:core:2.0:User:active";
        assert_eq!(Path::parse(core), path("active", None, None));
        let other = "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:active";
        assert_ne!(Path::parse(other).name, "active");
        for odd in ["", "[", "]a[", "é", "a[é]", "."] {
            Path::parse(odd);
        }
    }

    #[test]
    fn filters_are_read_and_everything_else_is_refused() {
        let found = parse(r#"emails[type eq "work"].value EQ "a \" and b" and id eq "x""#);
        let found = found.unwrap();
        assert_eq!((&*found[0].1, &*found[1].1), ("a \" and b", "x"));
        assert_eq!(found[0].0.name, "emails");
        for wrong in [
            "",
            "a",
            "a eq",
            "a eq ",
            "a eq b",
            "a eq \"b",
            "a eq true",
            "a ne \"b\"",
            "a eq \"b\" or c eq \"d\"",
            "a eq \"b\" and",
            "not (a eq \"b\")",
            "é é é",
            "a [b",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
        assert_eq!(single_value("value eq \"x\"").unwrap(), "x");
        assert!(single_value("type eq \"x\"").is_err());
    }
}
