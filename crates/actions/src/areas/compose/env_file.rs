//! Files with one `NAME=value` per line, such as `.env`, with the same rules as Docker Compose.

use std::{cell::Cell, collections::BTreeMap};

use podnest_core::{Error, Result, Secret};

use super::{MOST_FILLED_IN, fill};

/// Reads an env file. A value can use those before it and `own`, which win, as in
/// `postgres://${USER}@db`. In single quotes everything stays as it is.
pub fn read_env_file(
    text: &str,
    own: &BTreeMap<String, Secret>,
) -> Result<BTreeMap<String, Secret>> {
    let mut all: BTreeMap<String, Secret> = BTreeMap::new();
    // Each use counts, or a small file could become a huge one.
    let left = Cell::new(Some(MOST_FILLED_IN));
    let mut rest = text.trim_start_matches('\u{feff}');
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        let start = line.trim_start();
        let Some((name, value)) = start.split_once('=').filter(|_| !start.starts_with('#')) else {
            rest = after;
            continue;
        };
        let name = name.strip_prefix("export ").unwrap_or(name).trim();
        // A value in quotes can go on in the next lines.
        let from = rest[line.len() - value.len()..].trim_start_matches([' ', '\t']);
        let quote = from.chars().next().filter(|c| matches!(c, '"' | '\''));
        let quoted = quote.and_then(|quote| Some((quote, in_quotes(&from[1..], quote)?)));
        let (value, is_plain) = match quoted {
            Some((quote, (value, after_quote))) => {
                rest = after_quote.split_once('\n').map_or("", |(_, after)| after);
                (value, quote == '\'')
            }
            None => {
                rest = after;
                let value = value.split(" #").next().unwrap_or_default().trim();
                (value.replace("\\$", "$$"), false)
            }
        };
        let get = |name: &str| {
            let value = own.get(name).or_else(|| all.get(name))?.expose();
            left.set(left.get()?.checked_sub(value.len()));
            left.get().map(|_| value.to_owned())
        };
        // What cannot be filled in, such as a `${` without an end, was meant as it is.
        let value = if is_plain { value } else { fill(&value, &get).unwrap_or(value) };
        if left.get().is_none() {
            let message = "The env files are too large with their values filled in.";
            return Err(Error::invalid("compose", message));
        }
        all.insert(name.to_owned(), value.into());
    }
    Ok(all)
}

/// The value up to the closing quote, and what comes after it. In double quotes, a `$` that stays
/// one is written twice for `fill`.
fn in_quotes(text: &str, quote: char) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        if c == quote {
            return Some((value, &text[at + 1..]));
        }
        if c != '\\' || quote == '\'' {
            value.push(c);
            continue;
        }
        match chars.next()?.1 {
            'n' => value.push('\n'),
            'r' => value.push('\r'),
            't' => value.push('\t'),
            '$' => value.push_str("$$"),
            c @ ('"' | '\\') => value.push(c),
            c => value.extend(['\\', c]),
        }
    }
    None
}

/// Reads an env file as Podnest did before it filled in values. Only for versions from then: a
/// database that got its password this way must not get another one.
pub fn read_old_env_file(text: &str) -> BTreeMap<String, Secret> {
    let mut all = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((name, value)) = line.split_once('=').filter(|_| !line.starts_with('#')) else {
            continue;
        };
        let value = value.trim();
        let quoted = |quote: char| {
            value.strip_prefix(quote).and_then(|rest| rest.rsplit_once(quote)).map(|(text, _)| text)
        };
        let value = if let Some(text) = quoted('\'') {
            text.to_owned()
        } else if let Some(text) = quoted('"') {
            text.replace("\\n", "\n").replace("\\\"", "\"")
        } else {
            value.split(" #").next().unwrap_or_default().trim_end().to_owned()
        };
        all.insert(name.trim().to_owned(), value.into());
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> BTreeMap<String, String> {
        let own = [("DB_PASSWORD".to_owned(), "its$own".into()), ("NAME".into(), "mine".into())];
        let all = read_env_file(text, &own.into()).unwrap();
        all.into_iter().map(|(name, value)| (name, value.expose().to_owned())).collect()
    }

    #[test]
    fn values_use_the_ones_before_them() {
        let all = read(
            r#"
DB_USER=shop
NAME=theirs
export URL=postgres://${DB_USER}:${DB_PASSWORD}@db/$NAME # a comment
QUOTED="${DB_USER}-${NOBODY:-else}"
PLAIN='$DB_USER'
ESCAPED=\$DB_USER
QUOTED_TOO="\$DB_USER\n"
TWICE=$$DB_USER
ODD=a${b
LATER=$END
END=1
"#,
        );
        for (name, value) in [
            ("URL", "postgres://shop:its$own@db/mine"),
            ("NAME", "theirs"),
            ("QUOTED", "shop-else"),
            ("PLAIN", "$DB_USER"),
            ("ESCAPED", "$DB_USER"),
            ("QUOTED_TOO", "$DB_USER\n"),
            ("TWICE", "$DB_USER"),
            ("ODD", "a${b"),
            ("LATER", ""),
            ("END", "1"),
        ] {
            assert_eq!(all[name], value, "{name}");
        }
    }

    #[test]
    fn the_usual_ways_to_write_a_value_are_read() {
        let all = read(
            "# a=b\n\nA=1\r\nB = two words \nKEY=\"-----BEGIN\nabc==\n-----END\" # note\n\
             EMPTY= # note\nE=\nF=a#b\nG='it\nis'\nI=x=y==\nbroken\nJ=\"a\\\"b\"\n\
             H=\"open",
        );
        let expected = [
            ("A", "1"),
            ("B", "two words"),
            ("KEY", "-----BEGIN\nabc==\n-----END"),
            ("EMPTY", ""),
            ("E", ""),
            ("F", "a#b"),
            ("G", "it\nis"),
            ("H", "\"open"),
            ("I", "x=y=="),
            ("J", "a\"b"),
        ];
        for (name, value) in expected {
            assert_eq!(all.get(name).map(String::as_str), Some(value), "{name}");
        }
    }

    #[test]
    fn a_small_file_cannot_become_a_huge_one() {
        let mut text = "A0=0123456789\n".to_owned();
        for n in 1..60 {
            text += &format!("A{n}=$A{before}$A{before}\n", before = n - 1);
        }
        assert!(read_env_file(&text, &BTreeMap::new()).is_err());
    }
}
