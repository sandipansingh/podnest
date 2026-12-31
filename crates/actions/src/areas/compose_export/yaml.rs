//! Writes YAML that a person can read and change. Every text is in quotes, so none of them can
//! turn into something else, such as `no` into a boolean.

use std::fmt::Write;

pub enum Yaml {
    /// Written as it is. Only for our own words and numbers.
    Plain(String),
    Text(String),
    List(Vec<Yaml>),
    /// In this order.
    Map(Vec<(String, Yaml)>),
}

impl Yaml {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn texts<T: Into<String>>(texts: impl IntoIterator<Item = T>) -> Self {
        Self::List(texts.into_iter().map(Self::text).collect())
    }
}

/// Docker Compose fills in `$NAME` everywhere, so a `$` that is only a `$` is written twice.
pub fn plain(text: &str) -> String {
    text.replace('$', "$$")
}

pub fn write(yaml: &Yaml) -> String {
    let mut out = String::new();
    block(yaml, 0, &mut out);
    out
}

fn block(yaml: &Yaml, depth: usize, out: &mut String) {
    let space = "  ".repeat(depth);
    match yaml {
        Yaml::Map(entries) => {
            for (key, value) in entries {
                let _ = write!(out, "{space}{}:", name(key));
                after(value, depth, out);
            }
        }
        Yaml::List(items) => {
            for item in items {
                let _ = write!(out, "{space}-");
                after(item, depth, out);
            }
        }
        Yaml::Plain(_) | Yaml::Text(_) => after(yaml, depth, out),
    }
}

/// What follows a `key:` or a `-`.
fn after(yaml: &Yaml, depth: usize, out: &mut String) {
    match yaml {
        Yaml::Plain(text) => {
            let _ = writeln!(out, " {text}");
        }
        Yaml::Text(text) if has_simple_lines(text) => {
            out.push_str(" |-\n");
            for line in text.lines() {
                let space = if line.is_empty() { String::new() } else { "  ".repeat(depth + 1) };
                let _ = writeln!(out, "{space}{line}");
            }
        }
        Yaml::Text(text) => {
            let _ = writeln!(out, " {}", quoted(text));
        }
        Yaml::List(items) if items.is_empty() => out.push_str(" []\n"),
        Yaml::Map(entries) if entries.is_empty() => out.push_str(" {}\n"),
        Yaml::List(_) | Yaml::Map(_) => {
            out.push('\n');
            block(yaml, depth + 1, out);
        }
    }
}

/// Whether it can be written line by line without losing anything.
fn has_simple_lines(text: &str) -> bool {
    text.contains('\n')
        && !text.starts_with(char::is_whitespace)
        && !text.ends_with('\n')
        && !text.chars().any(|c| c != '\n' && is_odd(c))
}

fn is_odd(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}' | '\u{fffe}' | '\u{ffff}')
}

/// A key, in quotes only if it could be read as something else, such as `123` or `true`.
fn name(key: &str) -> String {
    let word = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    let lower = key.to_ascii_lowercase();
    let odd = ["true", "false", "null", "yes", "no", "on", "off", "y", "n"];
    if word && !odd.contains(&lower.as_str()) { key.to_owned() } else { quoted(key) }
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if is_odd(c) => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_stay_text() {
        for key in ["123", "1e3", "0x1f", "null", "true", "TRUE", "No", "y", "", "a b", "a: b"] {
            assert_eq!(name(key), format!("\"{key}\""));
        }
        for key in ["web", "web-2", "API_KEY", "_x", "nobody"] {
            assert_eq!(name(key), key);
        }
    }

    #[test]
    fn it_is_easy_to_read() {
        let map = |entries: Vec<(&str, Yaml)>| {
            Yaml::Map(entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())
        };
        let file = map(vec![
            ("image", Yaml::text("a:1")),
            ("list", Yaml::texts(["no", "a \"b\" \\ é\t"])),
            ("script", Yaml::text("one\n\n  two")),
            ("empty", map(vec![])),
            ("deep", map(vec![("none", Yaml::Plain("true".into()))])),
        ]);
        let expected = "image: \"a:1\"\nlist:\n  - \"no\"\n  - \"a \\\"b\\\" \\\\ é\\u0009\"\n\
                        script: |-\n  one\n\n    two\nempty: {}\ndeep:\n  none: true\n";
        assert_eq!(write(&file), expected);
    }
}
