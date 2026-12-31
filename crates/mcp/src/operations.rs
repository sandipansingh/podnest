//! What the API can do, read from its own description.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Map, Value, json};

/// A person's own account, signing in, messages from outside, and the assistant, which is an AI
/// itself. No key is of use there.
const NOT_FOR_AN_AI: [&str; 8] =
    ["/assistant", "/hooks/", "/me", "/scim/", "/setup", "/sign-in", "/sign-out", "/sso/"];
/// Makes a change like every other, but the action is only known when it runs.
const UNDO: &str = "/audit-events/{id}/undo";
/// Everything else in a value is encoded, so that it stays one part of the address.
const PART: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_');

pub struct Operations {
    all: Vec<Operation>,
    schemas: Value,
}

pub struct Operation {
    pub method: String,
    path: String,
    summary: String,
    pub planned: bool,
    /// The name of the change it makes. It is what the server checks the approval for.
    action: Option<String>,
    permission: Option<String>,
    parameters: Vec<Value>,
    body: Option<Value>,
}

impl Operations {
    pub fn new(mut description: Value) -> Self {
        let mut all = Vec::new();
        for (path, item) in description["paths"].as_object().into_iter().flatten() {
            for method in ["get", "post", "put", "patch", "delete"] {
                all.extend(item.get(method).and_then(|about| Operation::new(method, path, about)));
            }
        }
        Self { all, schemas: description["components"]["schemas"].take() }
    }

    pub fn find(&self, name: &str) -> Result<&Operation, String> {
        self.all.iter().find(|operation| operation.name() == name.trim()).ok_or_else(|| {
            "There is no such operation for you. list_operations shows all of them.".to_owned()
        })
    }

    pub fn list(&self, search: &str) -> String {
        let search = search.to_lowercase();
        let lines: Vec<_> = self
            .all
            .iter()
            .map(|operation| {
                let later = if operation.planned { " (not built yet)" } else { "" };
                format!("{}: {}{later}", operation.name(), operation.summary)
            })
            .filter(|line| {
                let line = line.to_lowercase();
                search.split_whitespace().all(|word| line.contains(word))
            })
            .collect();
        if lines.is_empty() { "No operation has these words.".into() } else { lines.join("\n") }
    }

    pub fn describe(&self, operation: &Operation) -> String {
        let body = operation.body.clone().map(|body| self.resolve(body, &mut Vec::new()));
        let about = json!({
            "operation": operation.name(),
            "summary": operation.summary,
            "not_built_yet": operation.planned,
            "changes_something": !operation.reads(),
            "permission": operation.permission,
            "path": operation.of("path").collect::<Vec<_>>(),
            "query": operation.of("query").collect::<Vec<_>>(),
            "body": body,
        });
        format!("{about:#}")
    }

    /// Writes out the types that a type refers to. `open` are the ones around it.
    fn resolve(&self, value: Value, open: &mut Vec<String>) -> Value {
        match value {
            Value::Array(items) => items.into_iter().map(|item| self.resolve(item, open)).collect(),
            Value::Object(fields) => {
                let name = fields.get("$ref").and_then(Value::as_str);
                let Some(name) = name.and_then(|name| name.rsplit('/').next()) else {
                    let resolved =
                        fields.into_iter().map(|(name, value)| (name, self.resolve(value, open)));
                    return Value::Object(resolved.collect());
                };
                if open.iter().any(|around| around == name) {
                    return json!({ "description": format!("Another {name}") });
                }
                open.push(name.to_owned());
                let schema = self.schemas.get(name).cloned().unwrap_or_default();
                let schema = self.resolve(schema, open);
                open.pop();
                schema
            }
            other => other,
        }
    }
}

impl Operation {
    /// Nothing if it is not for an AI.
    fn new(method: &str, path: &str, about: &Value) -> Option<Self> {
        let text = |name: &str| about[name].as_str().map(str::to_owned);
        let operation = Self {
            method: method.to_uppercase(),
            path: path.to_owned(),
            summary: text("summary").unwrap_or_default(),
            planned: about["x-podnest-planned"] == true,
            action: text("x-podnest-action"),
            permission: text("x-podnest-permission"),
            parameters: about["parameters"].as_array().cloned().unwrap_or_default(),
            body: about.pointer("/requestBody/content/application~1json/schema").cloned(),
        };
        // A route that changes something without an action is not checked for approval.
        let known = operation.reads()
            || operation.action.is_some()
            || operation.planned
            || operation.path == UNDO;
        let personal = NOT_FOR_AN_AI.iter().any(|start| {
            path == *start || path.starts_with(&format!("{}/", start.trim_end_matches('/')))
        });
        (known && !personal && !path.ends_with("/terminal")).then_some(operation)
    }

    fn name(&self) -> String {
        format!("{} {}", self.method, self.path)
    }

    pub fn reads(&self) -> bool {
        self.method == "GET"
    }

    pub fn has_preview(&self) -> bool {
        self.action.is_some() || self.planned
    }

    /// `plan` is left out, because it decides whether something happens. The tools set it.
    fn of(&self, place: &str) -> impl Iterator<Item = &Value> {
        self.parameters.iter().filter(move |about| about["in"] == place && about["name"] != "plan")
    }

    fn check_names(&self, place: &str, given: &Map<String, Value>) -> Result<(), String> {
        let unknown = given.keys().find(|name| self.of(place).all(|about| about["name"] != **name));
        unknown
            .map_or(Ok(()), |name| Err(format!("{} has no {place} value {name:?}.", self.name())))
    }

    /// The address with its values.
    pub fn fill(&self, values: &Map<String, Value>) -> Result<String, String> {
        self.check_names("path", values)?;
        let mut parts = Vec::new();
        for part in self.path.split('/') {
            let Some(name) = part.strip_prefix('{').and_then(|part| part.strip_suffix('}')) else {
                parts.push(part.to_owned());
                continue;
            };
            let value = values.get(name).and_then(plain);
            let value = value.ok_or_else(|| format!("The path value {name:?} is missing."))?;
            // These would lead to another address.
            if ["", ".", ".."].contains(&&*value) {
                return Err(format!("The path value {name:?} is wrong."));
            }
            parts.push(utf8_percent_encode(&value, PART).to_string());
        }
        Ok(parts.join("/"))
    }

    pub fn query(&self, values: &Map<String, Value>) -> Result<Vec<(String, String)>, String> {
        self.check_names("query", values)?;
        let pair = |(name, value): (&String, &Value)| {
            let value =
                plain(value).ok_or_else(|| format!("The query value {name:?} is wrong."))?;
            Ok((name.clone(), value))
        };
        values.iter().map(pair).collect()
    }
}

fn plain(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
}
