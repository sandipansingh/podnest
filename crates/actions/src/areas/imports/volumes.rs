//! Coolify makes each named volume that a Compose file uses, also when the file does not list it.
//! Docker Compose and Podnest want the list.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::areas::compose::MOST_BYTES;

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

fn missing(text: &str) -> Option<BTreeSet<String>> {
    if text.len() > MOST_BYTES {
        return None;
    }
    let options = serde_saphyr::options! { with_snippet: false };
    let file: Value = serde_saphyr::from_str_with_options(text, options).ok()?;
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
    fn other_files_stay_as_they_are() {
        for text in ["", "a: [", "services: 1", "services: { web: { image: x } }\r\n"] {
            assert_eq!(list_volumes(text), text);
        }
    }
}
