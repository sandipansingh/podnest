//! `${NAME}` in Compose files, with the same rules as Docker Compose.

use std::{cell::RefCell, collections::BTreeSet};

use podnest_core::{Error, Result};

/// How deep `${A:-${B:-…}}` may go. Each level is a call, so without an end a small file could fill
/// the stack and stop the whole program.
const DEEPEST: usize = 20;

/// Fills in the variables of a text. A `$` that starts none stays as it is.
pub fn fill(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    fill_at(text, &Values { env, empty: &|_| (), must: true }, 0)
}

/// Adds the variables that become empty without a word, because they have neither a value nor
/// another text for that case.
pub(super) fn add_missing(
    text: &str,
    env: &dyn Fn(&str) -> Option<String>,
    missing: &RefCell<BTreeSet<String>>,
) {
    let empty = |name: &str| {
        missing.borrow_mut().insert(name.to_owned());
    };
    // A mistake in the text is told where the text is used.
    let _ = fill_at(text, &Values { env, empty: &empty, must: true }, 0);
}

/// The variables that a file needs but has no value for, also those with `${NAME:?why}`. One with
/// another text for that case, as in `${NAME:-2g}`, needs none.
pub(super) fn needed(text: &str, env: &dyn Fn(&str) -> Option<String>) -> BTreeSet<String> {
    let needed = RefCell::new(BTreeSet::new());
    let empty = |name: &str| {
        needed.borrow_mut().insert(name.to_owned());
    };
    // Line by line, because a mistake in one, such as in a comment, says nothing about the others.
    for line in text.lines() {
        let _ = fill_at(line, &Values { env, empty: &empty, must: false }, 0);
    }
    needed.into_inner()
}

struct Values<'a> {
    env: &'a dyn Fn(&str) -> Option<String>,
    /// Hears of each variable without a value.
    empty: &'a dyn Fn(&str),
    /// Whether `${NAME:?why}` without a value is a mistake.
    must: bool,
}

impl Values<'_> {
    fn or_empty(&self, name: &str) -> String {
        (self.env)(name).unwrap_or_else(|| {
            (self.empty)(name);
            String::new()
        })
    }
}

fn fill_at(text: &str, env: &Values, depth: usize) -> Result<String> {
    if depth > DEEPEST {
        return Err(wrong("Too many variables are inside each other."));
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('$') {
            out.push('$');
            rest = after;
        } else if let Some(after) = rest.strip_prefix('{') {
            let end = closing(after).ok_or_else(|| wrong("A \"${\" has no \"}\"."))?;
            out.push_str(&braces(&after[..end], env, depth)?);
            rest = &after[end + 1..];
        } else {
            let (name, after) = split_name(rest);
            if name.is_empty() {
                out.push('$');
            } else {
                out.push_str(&env.or_empty(name));
            }
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// The place of the `}` that ends an opened `${`.
fn closing(text: &str) -> Option<usize> {
    let mut open = 0;
    let bytes = text.as_bytes();
    for (i, byte) in bytes.iter().enumerate() {
        match byte {
            b'{' if i > 0 && bytes[i - 1] == b'$' => open += 1,
            b'}' if open == 0 => return Some(i),
            b'}' => open -= 1,
            _ => {}
        }
    }
    None
}

fn split_name(text: &str) -> (&str, &str) {
    if text.starts_with(|c: char| c.is_ascii_digit()) {
        return ("", text);
    }
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
    text.split_at(end.unwrap_or(text.len()))
}

fn braces(text: &str, env: &Values, depth: usize) -> Result<String> {
    let (name, rest) = split_name(text);
    if name.is_empty() {
        return Err(wrong("A \"${\" is not followed by the name of a variable."));
    }
    if rest.is_empty() {
        return Ok(env.or_empty(name));
    }
    let value = (env.env)(name);
    // With a colon, an empty value counts as missing.
    let (rest, value) = match rest.strip_prefix(':') {
        Some(rest) => (rest, value.filter(|value| !value.is_empty())),
        None => (rest, value),
    };
    let mut chars = rest.chars();
    let sign = chars.next();
    let word = chars.as_str();
    match (sign, value) {
        (Some('-' | '?'), Some(value)) => Ok(value),
        (Some('-'), None) | (Some('+'), Some(_)) => fill_at(word, env, depth + 1),
        (Some('+'), None) => Ok(String::new()),
        (Some('?'), None) if !env.must => Ok(env.or_empty(name)),
        (Some('?'), None) => {
            let why = fill_at(word, env, depth + 1)?;
            let why = if why.is_empty() { String::new() } else { format!(" ({why})") };
            Err(wrong(&format!("The variable {name} needs a value{why}. Add it to the env vars.")))
        }
        _ => Err(wrong(&format!("\"${{{name}\" is followed by something that is not allowed."))),
    }
}

fn wrong(message: &str) -> Error {
    Error::invalid("compose", message)
}
