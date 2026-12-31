//! Env vars as Coolify keeps them, with the values a running app would see there.

use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};

use podnest_actions::areas::imports::FoundVar;
use regex::{Captures, Regex};

use super::client::Row;

/// `{{project.NAME}}` and the like stand for a shared one.
static SHARED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*(?:team|project|environment|server)\.[^{}]*\}\}")
        .expect("the pattern is right")
});
/// `$NAME` and `${NAME}` stand for another one of the same service, and `\$` for a plain `$`.
static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\\\$|\$\{([A-Za-z_][A-Za-z0-9_]*)\}|\$([A-Za-z_][A-Za-z0-9_]*)")
        .expect("the pattern is right")
});
/// One can name another that names a third. More than this is a circle.
const DEEPEST: usize = 5;
/// What filling in may add to one env var, and to all of one service.
const LONGEST: usize = 64 * 1024;
const MOST_ADDED: usize = 256 * 1024;

#[derive(Default)]
pub struct Env {
    pub vars: Vec<FoundVar>,
    pub notes: Vec<String>,
    /// Whether a shared one was filled in.
    pub shared: bool,
}

struct Raw {
    name: String,
    value: String,
    /// Its `$` stands for nothing else.
    literal: bool,
    build_time: bool,
    run_time: bool,
}

/// Env vars that only Nixpacks reads are left out, unless it builds the app here too.
pub fn read(rows: &[Row], with_nixpacks: bool) -> Env {
    let mut env = Env::default();
    let mut all: Vec<Raw> = Vec::new();
    let mut only_build = false;
    for row in rows.iter().filter(|row| !row.yes("is_preview")) {
        let Some(name) = row.owned("key") else { continue };
        if name.starts_with("NIXPACKS_") && !with_nixpacks {
            env.notes.push(format!(
                "{} is left out, because Nixpacks does not build it here.",
                short(&name)
            ));
            continue;
        }
        let whole = |field: &str| row.get(field).and_then(|value| value.as_str());
        if row.yes("is_shown_once") && whole("value").is_none() {
            env.notes.push(format!(
                "The env var {} is locked in Coolify, which never shows it again. Add it here by \
                 hand.",
                short(&name)
            ));
            continue;
        }
        let mut value = whole("value").unwrap_or_default().to_owned();
        // Looking through a very long one takes seconds, and nobody writes one with names in it.
        let long = value.len() > LONGEST;
        let literal = long || row.yes("is_literal") || row.yes("is_multiline");
        if SHARED.is_match(&value) {
            // Coolify already knows what it stands for.
            value = plain(whole("real_value").unwrap_or(&value), literal);
            if SHARED.is_match(&value) {
                env.notes.push(format!(
                    "The env var {} is left out, because the shared one it refers to does not \
                     exist or is locked.",
                    short(&name)
                ));
                continue;
            }
            env.shared = true;
        }
        let build_time = row.flag("is_buildtime").or(row.flag("is_build_time")).unwrap_or(true);
        let run_time = row.flag("is_runtime").unwrap_or(true);
        only_build |= !run_time;
        all.push(Raw { name, value, literal, build_time, run_time });
    }
    // With the same name, the one of the running app counts.
    all.sort_by_key(|raw| !raw.run_time);
    let mut seen = BTreeSet::new();
    all.retain(|raw| seen.insert(raw.name.clone()));
    let values = fill(&all);
    for (raw, value) in all.iter().zip(values) {
        if !raw.literal {
            // What stands after the `$` can be a part of a password, so it is not repeated.
            if names(&raw.value).any(|name| !seen.contains(name)) {
                env.notes.push(format!(
                    "The env var {} has a $ in front of something that is not one of its env \
                     vars. It stays as text.",
                    short(&raw.name)
                ));
            }
        }
        let var = FoundVar::new(&raw.name, value.into());
        env.vars.push(FoundVar { build_time: raw.build_time, ..var });
    }
    if only_build {
        env.notes.push(
            "Env vars that were only there while building are also seen by the running app here."
                .into(),
        );
    }
    env
}

/// A name for a note.
pub fn short(name: &str) -> &str {
    name.char_indices().nth(100).map_or(name, |(end, _)| &name[..end])
}

fn names(text: &str) -> impl Iterator<Item = &str> {
    OTHER.captures_iter(text).filter_map(|found| found.get(1).or(found.get(2))).map(|m| m.as_str())
}

/// Each round fills in what the round before found, so that names in a circle come to an end.
fn fill(all: &[Raw]) -> Vec<String> {
    let mut values: Vec<_> = all.iter().map(|raw| raw.value.clone()).collect();
    for _ in 0..DEEPEST {
        let known: HashMap<_, _> = all.iter().map(|raw| &*raw.name).zip(&values).collect();
        let mut left = MOST_ADDED;
        let next = all.iter().map(|raw| {
            if raw.literal {
                return raw.value.clone();
            }
            let start = LONGEST.min(left);
            let mut room = start;
            let filled = OTHER.replace_all(&raw.value, |found: &Captures| {
                let Some(name) = found.get(1).or(found.get(2)) else { return "$".to_owned() };
                match known.get(name.as_str()) {
                    Some(value) if value.len() <= room => {
                        room -= value.len();
                        (*value).clone()
                    }
                    _ => found[0].to_owned(),
                }
            });
            let filled = filled.into_owned();
            left -= start - room;
            filled
        });
        let next: Vec<_> = next.collect();
        if next == values {
            break;
        }
        values = next;
    }
    values
}

/// Older versions of Coolify give the filled-in value as it is written into a file: in single
/// quotes, or with a backslash before each quote.
fn plain(value: &str, literal: bool) -> String {
    if literal {
        let inside = value.strip_prefix('\'').and_then(|rest| rest.strip_suffix('\''));
        return inside.unwrap_or(value).to_owned();
    }
    let mut before = ' ';
    let mut quotes = 0;
    for c in value.chars() {
        if matches!(c, '"' | '\'') {
            if before != '\\' {
                return value.to_owned();
            }
            quotes += 1;
        }
        before = c;
    }
    if quotes == 0 {
        return value.to_owned();
    }
    value.replace("\\\"", "\"").replace("\\'", "'").replace("\\\\", "\\")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn read_all(rows: Value) -> Env {
        let rows = rows.as_array().unwrap().iter().map(|row| Row(row.as_object().unwrap().clone()));
        read(&rows.collect::<Vec<_>>(), false)
    }

    fn values(env: &Env) -> Vec<(&str, &str)> {
        env.vars.iter().map(|var| (&*var.name, var.value.expose())).collect()
    }

    #[test]
    fn a_name_of_another_one_is_filled_in() {
        let env = read_all(json!([
            { "key": "URL", "value": "https://$HOST/${PATH_PART}" },
            { "key": "HOST", "value": "shop.example.com" },
            { "key": "PATH_PART", "value": "a$HOST" },
            { "key": "PRICE", "value": "5$HOST", "is_literal": true },
            { "key": "COST", "value": r"\$HOST" },
            { "key": "ODD", "value": "pa$sword" },
        ]));
        assert_eq!(
            values(&env),
            [
                ("URL", "https://shop.example.com/ashop.example.com"),
                ("HOST", "shop.example.com"),
                ("PATH_PART", "ashop.example.com"),
                ("PRICE", "5$HOST"),
                ("COST", "$HOST"),
                ("ODD", "pa$sword"),
            ]
        );
        assert!(env.notes[0].contains("ODD") && !env.notes[0].contains("sword"));
    }

    #[test]
    fn one_env_var_gives_one_short_note() {
        let (key, value) = ("K".repeat(20_000), "$a".repeat(20_000));
        let env = read_all(json!([{ "key": key, "value": value }]));
        assert_eq!(env.notes.len(), 1);
        assert!(env.notes[0].len() < 300);
    }

    #[test]
    fn names_that_go_in_a_circle_come_to_an_end() {
        let many = "$A".repeat(50);
        let env = read_all(json!([{ "key": "A", "value": many }, { "key": "B", "value": "$A" }]));
        assert!(env.vars.iter().all(|var| var.value.expose().len() <= 2 * LONGEST));

        let long = "x".repeat(LONGEST);
        let mut rows = vec![json!({ "key": "LONG", "value": long })];
        rows.extend((0..100).map(|n| json!({ "key": format!("N{n}"), "value": "$LONG" })));
        let env = read_all(rows.into());
        let all: usize = env.vars.iter().map(|var| var.value.expose().len()).sum();
        assert!(all < LONGEST + MOST_ADDED + 1000, "{all}");
    }

    #[test]
    fn shared_ones_are_filled_in_by_coolify() {
        let env = read_all(json!([
            { "key": "A", "value": "{{ project.X }}", "real_value": "x" },
            { "key": "OLD", "value": "{{team.Y}}", "real_value": "'y'", "is_literal": true },
            { "key": "JSON", "value": "{{team.Z}}", "real_value": r#"{\"a\":\"b\"}"# },
            { "key": "NEW", "value": "{{team.Z}}", "real_value": r#"{"a":"\"b"}"# },
            { "key": "LOCKED", "value": "{{team.L}}", "real_value": "{{team.L}}" },
        ]));
        let expected =
            [("A", "x"), ("OLD", "y"), ("JSON", r#"{"a":"b"}"#), ("NEW", r#"{"a":"\"b"}"#)];
        assert_eq!(values(&env), expected);
        assert!(env.shared && env.notes[0].contains("LOCKED"));
    }

    #[test]
    fn what_cannot_come_over_is_noted() {
        let env = read_all(json!([
            { "key": "SECRET", "is_shown_once": true },
            { "key": "PREVIEW", "value": "p", "is_preview": true },
            { "key": "NIXPACKS_NODE_VERSION", "value": "22" },
            { "key": "TWICE", "value": "build", "is_runtime": false },
            { "key": "TWICE", "value": "run", "is_buildtime": false },
            { "key": "NOTHING", "value": null },
        ]));
        assert_eq!(values(&env), [("TWICE", "run"), ("NOTHING", "")]);
        assert!(!env.vars[0].build_time && env.vars[1].build_time);
        assert_eq!(env.notes.len(), 3, "{:?}", env.notes);
    }
}
