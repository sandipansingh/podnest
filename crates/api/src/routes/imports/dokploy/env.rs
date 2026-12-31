//! Env vars as Dokploy keeps them: one text in the format of the npm package `dotenv`, with
//! references such as `${{project.NAME}}` to the ones of the project and the environment.

use std::{collections::HashMap, sync::LazyLock};

use podnest_actions::areas::imports::{FoundVar, MOST_VARS};
use podnest_core::{Error, Result};
use regex::{Captures, Regex};

/// The pattern of `dotenv`, so that every text is read exactly as Dokploy reads it.
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    let value = r#"\s*'(?:\\'|[^'])*'|\s*"(?:\\"|[^"])*"|\s*`(?:\\`|[^`])*`|[^#\r\n]+"#;
    let line =
        format!(r"(?m)^\s*(?:export\s+)?([A-Za-z0-9_.-]+)(?:\s*=\s*?|:\s+?)({value})?\s*(?:#.*)?$");
    Regex::new(&line).expect("the pattern is right")
});
static REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$\{\{(.*?)\}\}").expect("the pattern is right"));

/// How much one import may still hold. A reference can put a long text into a service a thousand
/// times, so a small file could otherwise fill the memory.
pub struct Room {
    vars: usize,
    bytes: usize,
}

impl Default for Room {
    fn default() -> Self {
        Self { vars: MOST_VARS, bytes: 4 * 1024 * 1024 }
    }
}

/// Names and values, in the order of the text. A name that is there twice has its last value.
#[derive(Debug, Default)]
pub struct Env {
    all: Vec<(String, String)>,
    numbers: HashMap<String, usize>,
}

impl Env {
    pub fn read(text: Option<&str>) -> Self {
        let mut read = Self::default();
        let text = text.unwrap_or_default().replace("\r\n", "\n").replace('\r', "\n");
        for line in LINE.captures_iter(&text) {
            let raw = line.get(2).map_or("", |value| value.as_str().trim());
            let quote = raw.chars().next().filter(|c| "'\"`".contains(*c));
            let inside = quote.and_then(|quote| {
                raw.strip_prefix(quote).and_then(|rest| rest.strip_suffix(quote))
            });
            let mut value = inside.unwrap_or(raw).to_owned();
            if quote == Some('"') {
                value = value.replace("\\n", "\n").replace("\\r", "\r");
            }
            let name = &line[1];
            match read.numbers.get(name) {
                Some(number) => read.all[*number].1 = value,
                None => {
                    read.numbers.insert(name.to_owned(), read.all.len());
                    read.all.push((name.to_owned(), value));
                }
            }
        }
        read
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.numbers.get(name).map(|number| self.all[*number].1.as_str())
    }

    /// The ones of a service, with every reference filled in. One whose reference leads nowhere is
    /// left out, with a note. Dokploy does not deploy with such a one either.
    pub fn resolve(
        &self,
        project: &Self,
        environment: &Self,
        room: &mut Room,
    ) -> Result<(Vec<FoundVar>, Vec<String>)> {
        let too_much = || {
            let message = "Its env vars are too much for one import.";
            Err(Error::invalid("export", message))
        };
        let Some(left) = room.vars.checked_sub(self.all.len()) else { return too_much() };
        room.vars = left;
        let mut vars = Vec::new();
        let mut notes = Vec::new();
        for (name, value) in &self.all {
            let mut missing = None;
            let mut full = false;
            let mut fill = |text: &str, start: &str, from: &Self| {
                let replaced = REFERENCE.replace_all(text, |found: &Captures| {
                    let Some(wanted) = found[1].strip_prefix(start) else {
                        return found[0].to_owned();
                    };
                    let Some(value) = from.get(wanted) else {
                        missing.get_or_insert_with(|| found[1].to_owned());
                        return String::new();
                    };
                    let Some(left) = room.bytes.checked_sub(value.len()) else {
                        full = true;
                        return String::new();
                    };
                    room.bytes = left;
                    value.to_owned()
                });
                replaced.into_owned()
            };
            let value = fill(value, "project.", project);
            let value = fill(&value, "environment.", environment);
            let value = fill(&value, "", self);
            if full {
                return too_much();
            }
            match missing {
                None => vars.push(FoundVar::new(name, value.into())),
                Some(wanted) if wanted.starts_with("vault.") => notes.push(format!(
                    "The env var {name} is left out, because its value is in a secret store."
                )),
                Some(_) => notes.push(format!(
                    "The env var {name} is left out, because it refers to one that does not exist."
                )),
            }
        }
        Ok((vars, notes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<(String, String)> {
        Env::read(Some(text)).all
    }

    /// Each value is what `dotenv` 16 gives for the same text.
    #[test]
    fn it_reads_a_text_as_dotenv_does() {
        let table = [
            ("A=1", "1"),
            ("  export A = 1  ", "1"),
            ("A: 1", "1"),
            ("A=", ""),
            ("A=''", ""),
            ("A=a=b", "a=b"),
            ("A=one # two", "one"),
            ("A=one#two", "one"),
            ("A='one # two' # three", "one # two"),
            ("A=\"x\\ny\"", "x\ny"),
            ("A='x\\ny'", "x\\ny"),
            ("A=\"x\ny\"\nB=2", "x\ny"),
            ("A=`it's \"so\"`", "it's \"so\""),
            ("A=\"open", "\"open"),
            ("A=1\r\nB=2", "1"),
            ("# A=0\nA=1", "1"),
            ("A=0\nA=1", "1"),
            ("A=ü€", "ü€"),
        ];
        for (text, value) in table {
            assert_eq!(read(text)[0], ("A".to_owned(), value.to_owned()), "{text:?}");
        }
        for text in ["", "nothing", "=1", "# A=1"] {
            assert_eq!(read(text), [], "{text:?}");
        }
        assert_eq!(read("a.b-c=1\nB=2").len(), 2);
    }

    #[test]
    fn references_are_filled_in() {
        let project = Env::read(Some("NAME=shop\nTRICK=${{SECRET}}"));
        let environment = Env::read(Some("HOST=db"));
        let own = "SECRET=s\nA=${{project.NAME}}-${{environment.HOST}}\nB=${{A}}\nC=${{project.X}}\n\
                   D=${{vault.x}}\nE=${{project.TRICK}}\nF=$${{NOPE\nG=${{NOPE}}";
        let (vars, notes) =
            Env::read(Some(own)).resolve(&project, &environment, &mut Room::default()).unwrap();
        let vars: Vec<_> = vars.iter().map(|var| (var.name.as_str(), var.value.expose())).collect();
        let expected = [
            ("SECRET", "s"),
            ("A", "shop-db"),
            // Dokploy fills in the text of the other one as it was written.
            ("B", "${{project.NAME}}-${{environment.HOST}}"),
            ("E", "s"),
            ("F", "$${{NOPE"),
        ];
        assert_eq!(vars, expected);
        let names = |name: &str| notes.iter().any(|note| note.contains(&format!("var {name} ")));
        assert!(names("C") && names("D") && names("G"), "{notes:?}");
        assert_eq!(notes.len(), 3);
    }
}
