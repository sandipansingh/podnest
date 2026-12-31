//! Files with one `NAME=value` per line, such as `.podnest/dev.env`.

use std::{collections::BTreeMap, iter::Peekable, str::Chars};

pub fn read(text: &str) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let start = line.trim_start();
        let named = if start.starts_with('#') { None } else { start.split_once('=') };
        let Some((name, value)) = named else {
            rest = after;
            continue;
        };
        let name = name.trim();
        let name = name.strip_prefix("export ").unwrap_or(name).trim();
        // A value in quotes can go on in the next lines.
        let quoted = value.trim_start().chars().next().filter(|c| matches!(c, '"' | '\''));
        let quoted = quoted.and_then(|quote| {
            let from = &rest[rest.find('=')? + 1..].trim_start()[1..];
            in_quotes(from, quote)
        });
        let value = match quoted {
            Some((value, after_quote)) => {
                rest = after_quote.split_once('\n').map_or("", |(_, after)| after);
                value
            }
            None => {
                rest = after;
                value.split(" #").next().unwrap_or_default().trim().to_owned()
            }
        };
        all.insert(name.to_owned(), value);
    }
    all
}

/// The value up to the closing quote, and what comes after it.
fn in_quotes(text: &str, quote: char) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars: Peekable<Chars> = text.chars().peekable();
    let mut used = 0;
    while let Some(c) = chars.next() {
        used += c.len_utf8();
        if c == quote {
            return Some((value, &text[used..]));
        }
        if c == '\\'
            && quote == '"'
            && let Some(next) = chars.peek().copied()
            && let Some(meant) = match next {
                'n' => Some('\n'),
                'r' => Some('\r'),
                '"' | '\\' | '$' => Some(next),
                _ => None,
            }
        {
            chars.next();
            used += next.len_utf8();
            value.push(meant);
        } else {
            value.push(c);
        }
    }
    None
}

/// One line that [`read`] turns back into exactly this value.
pub fn line(name: &str, value: &str) -> String {
    let value = value.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
    format!("{name}=\"{}\"\n", value.replace('\r', "\\r"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_ways_to_write_a_value_are_read() {
        let text = "# a comment\n\nexport A=1\r\nB = two words \nC='$x \\n'\nD=\"a\\nb\"\n\
                    E=\nF=a#b # not part of it\nG=\"first\nsecond\"\nbroken\nH=x=y==\n";
        let all = read(text);
        let expected = [
            ("A", "1"),
            ("B", "two words"),
            ("C", "$x \\n"),
            ("D", "a\nb"),
            ("E", ""),
            ("F", "a#b"),
            ("G", "first\nsecond"),
            ("H", "x=y=="),
        ];
        let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(all, BTreeMap::from(expected));
    }

    #[test]
    fn every_value_comes_back_unchanged() {
        for value in ["", "a b", "\"", "'", "\\", "\\n", "a\nb\r\n", "$HOME #x", "🙂", " x "] {
            let all = read(&format!("{}{}", line("A", value), line("B", "next")));
            assert_eq!((&*all["A"], &*all["B"]), (value, "next"));
        }
    }
}
