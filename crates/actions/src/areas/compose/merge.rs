//! Puts several Compose files together, by the rules of Docker Compose: a later file adds to those
//! before it, or changes them. What comes out is one file, which is then checked like any other.
//! `crates/engine/tests/compose_merge.rs` compares it with the real one.

use std::collections::{HashMap, hash_map::Entry};

use podnest_core::{Error, Result};
use serde_json::{Map, Value, json};

use super::file::{MOST_BYTES, parse, wrong};

/// The files with their names, the first one first. One alone stays as it is.
pub fn merge(files: &[(String, String)]) -> Result<String> {
    if let [(_, only)] = files {
        return Ok(only.clone());
    }
    let too_large = || wrong("The Compose files are larger than 1 MB together.");
    if files.iter().map(|(_, text)| text.len()).sum::<usize>() > MOST_BYTES {
        return Err(too_large());
    }
    let mut all = Map::new();
    for (name, text) in files {
        let about = |error: Error| wrong(format!("{name}: {}", error.public_message()));
        // They would change what comes out, so they must not be passed over in silence.
        if let Some(tag) = ["!reset", "!override"].into_iter().find(|tag| has_tag(text, tag)) {
            return Err(about(wrong(format!("{tag} is not supported. Please write it without."))));
        }
        let Value::Object(next) = parse(text).map_err(about)? else {
            return Err(about(wrong("This is not a Compose file.")));
        };
        for (key, value) in next {
            let is_list = ["services", "volumes", "networks", "secrets", "configs"];
            match all.get_mut(&key) {
                Some(Value::Object(before)) if is_list.contains(&&*key) => {
                    let Value::Object(value) = value else { continue };
                    for (name, options) in value {
                        add(before, name, options, if key == "services" { service } else { any });
                    }
                }
                Some(before) => any(before, value),
                None => drop(all.insert(key, value)),
            }
        }
    }
    let text = Value::Object(all).to_string();
    if text.len() > MOST_BYTES {
        return Err(too_large());
    }
    Ok(text)
}

fn has_tag(text: &str, tag: &str) -> bool {
    let lines = text.lines().filter(|line| !line.trim_start().starts_with('#'));
    let border = |one: char| one.is_whitespace() || "[]{},".contains(one);
    lines.flat_map(|line| line.split(border)).any(|word| word == tag)
}

type Merge = fn(&mut Value, Value);

fn add(to: &mut Map<String, Value>, key: String, value: Value, merge: Merge) {
    match to.get_mut(&key) {
        Some(before) => merge(before, value),
        None => drop(to.insert(key, value)),
    }
}

/// Maps are merged, lists grow, and anything else is replaced.
fn any(before: &mut Value, next: Value) {
    match (before, next) {
        (_, Value::Null) => {}
        (Value::Object(before), Value::Object(next)) => {
            for (key, value) in next {
                add(before, key, value, any);
            }
        }
        (Value::Array(before), Value::Array(next)) => grow(before, next, Value::to_string),
        (before, next) => *before = next,
    }
}

fn replace(before: &mut Value, next: Value) {
    *before = next;
}

fn service(before: &mut Value, next: Value) {
    each(before, next, |key| match key {
        "command" | "entrypoint" => replace,
        "healthcheck" => health,
        "build" => build,
        "environment" | "labels" | "annotations" | "sysctls" => pairs,
        "env_file" | "dns" | "dns_opt" | "dns_search" | "tmpfs" | "label_file" => one_or_more,
        "extra_hosts" => hosts,
        "depends_on" => {
            |before, next| by_name(before, next, &json!({ "condition": "service_started" }))
        }
        "networks" => |before, next| by_name(before, next, &Value::Null),
        "deploy" => |before, next| {
            each(before, next, |key| if key == "labels" { pairs } else { any });
        },
        "ports" => |before, next| grow_lists(before, next, port),
        "volumes" => |before, next| grow_lists(before, next, |one| target(one, "")),
        "secrets" => |before, next| grow_lists(before, next, |one| target(one, "/run/secrets/")),
        "configs" => |before, next| grow_lists(before, next, |one| target(one, "/")),
        _ => any,
    });
}

/// Merges two maps, each key by its own rule.
fn each(before: &mut Value, next: Value, rule: fn(&str) -> Merge) {
    match (before, next) {
        (_, Value::Null) => {}
        (Value::Object(before), Value::Object(next)) => {
            for (key, value) in next {
                let rule = rule(&key);
                add(before, key, value, rule);
            }
        }
        (before, next) => *before = next,
    }
}

fn health(before: &mut Value, next: Value) {
    each(before, next, |key| if key == "test" { replace } else { any });
}

fn build(before: &mut Value, mut next: Value) {
    for side in [&mut *before, &mut next] {
        if side.is_string() {
            *side = json!({ "context": side.take() });
        }
    }
    each(before, next, |key| match key {
        "args" | "labels" | "additional_contexts" => pairs,
        "extra_hosts" => hosts,
        _ => any,
    });
}

/// `KEY=value` in a list means the same as `KEY: value`.
fn pairs(before: &mut Value, mut next: Value) {
    for side in [&mut *before, &mut next] {
        if let Value::Array(all) = side {
            let pair = |one: &Value| {
                let text = one.as_str().map_or_else(|| one.to_string(), str::to_owned);
                match text.split_once('=') {
                    Some((name, value)) => (name.to_owned(), json!(value)),
                    None => (text, Value::Null),
                }
            };
            *side = all.iter().map(pair).collect::<Map<_, _>>().into();
        }
    }
    each(before, next, |_| replace);
}

/// Names with their addresses, as a list or as a map. One name can have several addresses, so they
/// all stay.
fn hosts(before: &mut Value, mut next: Value) {
    for side in [&mut *before, &mut next] {
        if let Value::Object(all) = side {
            let line = |(name, address): (&String, &Value)| {
                let addresses =
                    address.as_array().cloned().unwrap_or_else(|| vec![address.clone()]);
                let line = |one: Value| one.as_str().map(|one| json!(format!("{name}:{one}")));
                addresses.into_iter().filter_map(line).collect::<Vec<_>>()
            };
            *side = all.iter().flat_map(line).collect::<Vec<_>>().into();
        }
    }
    grow_lists(before, next, |one| {
        one.as_str().map_or_else(|| one.to_string(), |one| one.replacen('=', ":", 1))
    });
}

/// A list of names means the same as a map without options.
fn by_name(before: &mut Value, mut next: Value, usual: &Value) {
    for side in [&mut *before, &mut next] {
        if let Value::Array(all) = side {
            let names = all.iter().filter_map(Value::as_str);
            *side =
                names.map(|name| (name.to_owned(), usual.clone())).collect::<Map<_, _>>().into();
        }
    }
    any(before, next);
}

fn one_or_more(before: &mut Value, mut next: Value) {
    for side in [&mut *before, &mut next] {
        if !side.is_array() && !side.is_null() {
            *side = json!([side.take()]);
        }
    }
    // An env file with options is the same one as without.
    grow_lists(before, next, |one| {
        one.as_str()
            .or_else(|| one.get("path")?.as_str())
            .map_or_else(|| one.to_string(), str::to_owned)
    });
}

fn grow_lists(before: &mut Value, next: Value, key: fn(&Value) -> String) {
    match (before, next) {
        (Value::Array(before), Value::Array(next)) => grow(before, next, key),
        (before, next) => any(before, next),
    }
}

/// One with the same key takes the place of the one before.
fn grow(before: &mut Vec<Value>, next: Vec<Value>, key: fn(&Value) -> String) {
    // Each key is made once, because a list can be as long as a file allows.
    let mut places = HashMap::with_capacity(before.len() + next.len());
    for (at, old) in before.iter().enumerate() {
        places.entry(key(old)).or_insert(at);
    }
    for one in next {
        match places.entry(key(&one)) {
            Entry::Occupied(at) => before[*at.get()] = one,
            Entry::Vacant(free) => {
                free.insert(before.len());
                before.push(one);
            }
        }
    }
}

/// Two ports are the same only if everything about them is.
fn port(one: &Value) -> String {
    let text = |key: &str| match one.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    if one.is_object() {
        let protocol = Some(text("protocol")).filter(|text| !text.is_empty());
        let protocol = protocol.unwrap_or_else(|| "tcp".to_owned());
        return format!("{}:{}:{}/{protocol}", text("host_ip"), text("published"), text("target"));
    }
    let short = one.as_str().map_or_else(|| one.to_string(), str::to_owned);
    let (short, protocol) = short.rsplit_once('/').unwrap_or((&short, "tcp"));
    let mut parts = split(short);
    let inside = parts.pop().unwrap_or_default();
    let server = parts.pop().unwrap_or_default();
    format!("{}:{server}:{inside}/{protocol}", parts.join(":"))
}

/// Where a service sees a volume, a secret or a config. Each place has only one.
fn target(one: &Value, usual: &str) -> String {
    let named = || one.get("target").or_else(|| one.get("source"))?.as_str();
    let path = match one.as_str() {
        Some(short) => {
            let parts = split(short);
            (*parts.get(1).or(parts.first()).unwrap_or(&"")).to_owned()
        }
        None => named().unwrap_or_default().to_owned(),
    };
    let path = if path.starts_with('/') { path } else { format!("{usual}{path}") };
    if path.len() > 1 { path.trim_end_matches('/').to_owned() } else { path }
}

/// The parts between colons. One inside `${A:-b}` or an address like `[::1]` is no border.
fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut start, mut depth) = (Vec::new(), 0, 0_u32);
    for (at, one) in text.char_indices() {
        match one {
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(files: &[&str]) -> Result<Value> {
        let named = |(at, text): (usize, &&str)| (format!("{at}.yaml"), (*text).to_owned());
        let files: Vec<_> = files.iter().enumerate().map(named).collect();
        merge(&files).map(|text| parse(&text).unwrap())
    }

    #[test]
    fn a_later_file_adds_and_changes() {
        let first = "services:\n  web:\n    image: a\n    command: one two\n    environment: [A=1, B=2]\n    \
                     ports: ['80:80']\n    volumes: ['${DATA:-./data}:/data', 'x:/x']\n    build: .\n\
                     volumes: { x: }\n";
        let second = "services:\n  web:\n    command: three\n    environment: { B: 3, C: }\n    \
                      ports: ['80:80/tcp', '443:443']\n    volumes: ['other:/data/']\n    \
                      build: { args: [V=1] }\n  db: { image: b }\nvolumes: { other: }\n";
        let web = json!({
            "image": "a", "command": "three", "environment": { "A": "1", "B": 3, "C": null },
            "ports": ["80:80/tcp", "443:443"], "volumes": ["other:/data/", "x:/x"],
            "build": { "context": ".", "args": ["V=1"] },
        });
        let all = json!({
            "services": { "web": web, "db": { "image": "b" } },
            "volumes": { "x": null, "other": null },
        });
        assert_eq!(merged(&[first, second]).unwrap(), all);
    }

    #[test]
    fn one_file_stays_as_it_is() {
        let only = "# mine\nservices: { a: { image: !reset b } }";
        assert_eq!(merge(&[("a".into(), only.into())]).unwrap(), only);
    }

    #[test]
    fn long_lists_are_put_together_in_moments() {
        // Two files that are just small enough together.
        let file = |first: usize| {
            let mut text = "services:\n  a:\n    ports:\n".to_owned();
            for port in first.. {
                let line = format!("    - '{port}:80'\n");
                if text.len() + line.len() > MOST_BYTES / 2 {
                    return (text, port - first);
                }
                text.push_str(&line);
            }
            unreachable!()
        };
        // Half of the second file is in the first one too.
        let (first, count) = file(100_000);
        let (second, more) = file(100_000 + count / 2);
        let start = std::time::Instant::now();
        let all = merged(&[&first, &second]).unwrap();
        let took = start.elapsed();
        assert_eq!(all["services"]["a"]["ports"].as_array().unwrap().len(), count / 2 + more);
        // Comparing each with each took hours.
        assert!(took < std::time::Duration::from_secs(30), "{took:?}");

        let why = merged(&[&first, &second, &second]).unwrap_err().public_message();
        assert!(why.contains("1 MB together"), "{why}");
    }

    #[test]
    fn says_which_file_is_wrong() {
        let good = "services: { a: { image: b } }";
        let tags = ["!reset []", "[!reset '80:80']", "{!override x: y}"];
        let tagged = tags.map(|tag| format!("services: {{ a: {{ ports: {tag} }} }}"));
        for wrong in ["services: [", "- a"].into_iter().chain(tagged.iter().map(String::as_str)) {
            let why = merged(&[good, wrong]).unwrap_err().public_message();
            assert!(why.starts_with("1.yaml: "), "{why}");
        }
    }
}
