//! Coolify makes each named volume that a Compose file uses, also when the file does not list it.
//! Docker Compose and Podnest want the list.

use std::collections::BTreeSet;

use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::Value;

use crate::areas::compose::MOST_BYTES;

/// A file can say with a few letters that a part of it comes again, and that part can hold such
/// letters too. This is how often that may happen in all files of an import together: a million
/// take 0.2 seconds.
const MOST_REPEATS: usize = 200_000;

/// Adds the volumes that are missing in the list at the end of a Compose file. A file that cannot
/// be understood stays as it is, and the check says what is wrong with it.
pub fn list_volumes(text: &str) -> String {
    let missing = missing(text).unwrap_or_default();
    if missing.is_empty() {
        return text.to_owned();
    }
    let mut lines: Vec<&str> = text.lines().collect();
    let line = |line: &&str| line.split('#').next().unwrap_or_default().trim_end() == "volumes:";
    let (at, space) = match lines.iter().position(line) {
        Some(at) => {
            // The same space as the names that are already there.
            let next = lines[at + 1..].iter().find(|line| {
                let line = line.trim();
                !line.is_empty() && !line.starts_with('#')
            });
            let space = next.map_or(0, |next| next.len() - next.trim_start().len());
            (at + 1, if space == 0 { 2 } else { space })
        }
        None => {
            lines.push("volumes:");
            (lines.len(), 2)
        }
    };
    let new: Vec<_> = missing.iter().map(|name| format!("{:space$}{name}:", "")).collect();
    lines.splice(at..at, new.iter().map(String::as_str));
    lines.join("\n") + "\n"
}

/// Whether one of these files takes more than its part of the time to read. Nobody else can change
/// anything while an import reads them, and it reads each one several times.
pub fn repeats_too_much<'a>(texts: impl Iterator<Item = &'a str> + Clone) -> bool {
    let most = MOST_REPEATS / texts.clone().count().max(1);
    let mut texts = texts.filter(|text| text.contains('*') && text.len() <= MOST_BYTES);
    texts.any(|text| {
        let error = read::<IgnoredAny>(text, most).err();
        error.is_some_and(|error| {
            matches!(error.original_error(), serde_saphyr::Error::AliasReplayLimitExceeded { .. })
        })
    })
}

fn read<T: DeserializeOwned>(text: &str, repeats: usize) -> Result<T, serde_saphyr::Error> {
    let options = serde_saphyr::options! {
        with_snippet: false,
        alias_limits: serde_saphyr::alias_limits! { max_total_replayed_events: repeats },
    };
    serde_saphyr::from_str_with_options(text, options)
}

fn missing(text: &str) -> Option<BTreeSet<String>> {
    if text.len() > MOST_BYTES {
        return None;
    }
    // Real files stay far below this. The import itself is checked with `repeats_too_much`.
    let file: Value = read(text, MOST_REPEATS / 10).ok()?;
    let listed = file.get("volumes").and_then(Value::as_object);
    let services = file.get("services")?.as_object()?.values();
    let mounts = services.filter_map(|service| service.get("volumes")?.as_array()).flatten();
    let used = mounts.filter_map(|mount| match mount {
        Value::String(text) => text.split_once(':').map(|(name, _)| name),
        long if long.get("type").and_then(Value::as_str) == Some("volume") => {
            long.get("source").and_then(Value::as_str)
        }
        _ => None,
    });
    let plain = |name: &&str| {
        name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
            // Without quotes, YAML would read these as a number or a yes.
            && name.contains(|c: char| c.is_ascii_alphabetic())
            && listed.is_none_or(|listed| !listed.contains_key(*name))
    };
    Some(used.filter(plain).map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::areas::compose::Stack;

    const SERVICES: &str = "services:\n  web:\n    image: x\n    volumes:\n      - data:/data\n      \
                            - ./conf:/conf\n      - /etc/localtime:/etc/localtime:ro\n      - \
                            /only\n      - ${NAME}:/x\n      - type: volume\n        source: \
                            more\n        target: /more\n";

    #[test]
    fn missing_volumes_are_added_to_the_list() {
        let new = list_volumes(SERVICES);
        assert_eq!(new, format!("{SERVICES}volumes:\n  data:\n  more:\n"));
        assert_eq!(list_volumes(&new), new);
        let some = format!("volumes: # mine\n\n    data:\n      name: a\n{SERVICES}");
        let expected = some.replace("mine\n", "mine\n    more:\n");
        assert_eq!(list_volumes(&some), expected);
        let empty = format!("volumes:\n{SERVICES}");
        assert_eq!(list_volumes(&empty), format!("volumes:\n  data:\n  more:\n{SERVICES}"));
        let fine = new.replace("      - ${NAME}:/x\n", "");
        assert!(Stack::new(fine).check().is_ok());
    }

    #[test]
    fn a_small_file_that_becomes_a_huge_one_is_noticed() {
        let mut huge = String::from("x-0: &a0 [1,1,1,1,1,1,1,1,1,1]\n");
        for depth in 1..7 {
            let again = vec![format!("*a{}", depth - 1); 10].join(",");
            huge += &format!("x-{depth}: &a{depth} [{again}]\n");
        }
        huge += "services: { web: { image: x } }\n";
        assert!(huge.len() < 600);
        assert!(repeats_too_much([huge.as_str()].into_iter()));
        assert_eq!(list_volumes(&huge), huge);
        // What people write: the same settings for each of ten services.
        let lines = (0..50).map(|number| format!("  A{number}: b\n")).collect::<String>();
        let services = (0..10).map(|number| format!("  s{number}:\n    image: x\n    <<: *all\n"));
        let fine = format!("x-all: &all\n{lines}services:\n{}", services.collect::<String>());
        assert!(!repeats_too_much(std::iter::repeat_n(fine.as_str(), 100)));
        assert!(!repeats_too_much(["a: [", "a: *b"].into_iter()));
    }

    #[test]
    fn other_files_stay_as_they_are() {
        for text in ["", "a: [", "services: 1", "services: { web: { image: x } }\r\n"] {
            assert_eq!(list_volumes(text), text);
        }
    }
}
