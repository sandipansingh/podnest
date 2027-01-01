//! Builds with the repo's own Dockerfile.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
};

use podnest_core::{Error, Result, Secret};

use super::{Recipe, source};

pub const DEFAULT: &str = "Dockerfile";
const MOST_BYTES: u64 = 1024 * 1024;

pub fn recipe(root: &Path, path: &str, stage: Option<&str>) -> Result<Recipe> {
    let text = read(root, path)?;
    // BuildKit gets the path as it is written, and follows links inside the context itself.
    let path = path.trim_start_matches('/');
    let mut args = vec![
        "--frontend=dockerfile.v0".into(),
        "--local=context=app".into(),
        "--local=dockerfile=app".into(),
        format!("--opt=filename={path}"),
    ];
    args.extend(stage.map(|stage| format!("--opt=target={stage}")));
    Ok(Recipe {
        context: root.to_owned(),
        extra: vec![],
        args,
        asks_for_secrets: text.contains("secret"),
    })
}

/// The same for a Dockerfile that is not in the context.
pub fn written(root: &Path, text: &str, ignore: Option<&str>, stage: Option<&str>) -> Recipe {
    let mut args = vec![
        "--frontend=dockerfile.v0".into(),
        "--local=context=app".into(),
        "--local=dockerfile=extra".into(),
        format!("--opt=filename={DEFAULT}"),
    ];
    args.extend(stage.map(|stage| format!("--opt=target={stage}")));
    let mut extra = vec![(DEFAULT.to_owned(), text.as_bytes().to_vec())];
    extra.extend(ignore.map(|text| (format!("{DEFAULT}.dockerignore"), text.as_bytes().to_vec())));
    Recipe { context: root.to_owned(), extra, args, asks_for_secrets: text.contains("secret") }
}

fn read(root: &Path, path: &str) -> Result<String> {
    let wrong = |why: &str| Error::invalid("source", format!("\"{path}\" {why}"));
    let unread = |_| wrong("could not be read.");
    let file = File::open(source::file(root, path)?).map_err(unread)?;
    if file.metadata().map_err(unread)?.len() > MOST_BYTES {
        return Err(wrong("is larger than 1 MB."));
    }
    let mut text = String::new();
    file.take(MOST_BYTES).read_to_string(&mut text).map_err(unread)?;
    Ok(text)
}

/// The values for the `ARG` lines of a Dockerfile, and the names there that are secret. Those get no
/// value, because arguments stay in the history of the image. A name without such a line is left
/// out, since BuildKit gives some to every step by itself, such as `HTTP_PROXY`.
pub fn values(
    root: &Path,
    path: &str,
    env: &BTreeMap<String, Secret>,
    open: &BTreeSet<String>,
) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let text = read(root, path)?;
    let (mut given, mut secret) = (BTreeMap::new(), vec![]);
    for name in arguments(&text) {
        // Those are for BuildKit itself, and no build may have them.
        let is_ours = name.to_ascii_uppercase().starts_with("BUILDKIT_");
        let Some(value) = env.get(&name).filter(|_| !is_ours) else {
            continue;
        };
        if open.contains(&name) {
            given.insert(name, value.expose().to_owned());
        } else if !text.contains(&format!("id={name}")) {
            secret.push(name);
        }
    }
    Ok((given, secret))
}

/// The names in all `ARG` lines.
fn arguments(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut lines = text.lines().map(str::trim).filter(|line| !line.starts_with('#'));
    while let Some(line) = lines.next() {
        let mut whole = line.to_owned();
        while whole.ends_with('\\') {
            whole.pop();
            whole.push(' ');
            whole.push_str(lines.next().unwrap_or_default());
        }
        let mut words = whole.split_whitespace();
        if words.next().is_some_and(|word| word.eq_ignore_ascii_case("ARG")) {
            names.extend(words.filter_map(|word| word.split('=').next()).map(str::to_owned));
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_arguments_of_a_dockerfile() {
        let text = "ARG VERSION=1\nFROM a:$VERSION\n  arg A B=\"2\" \\\n # no\n  C\r\n# ARG NO\n\
                    RUN echo \\\n ARG NO\nARGS NO\nENV NO=1\nARG D \\";
        let found: Vec<_> = arguments(text).into_iter().collect();
        assert_eq!(found, ["A", "B", "C", "D", "VERSION"]);
    }

    #[test]
    fn a_long_dockerfile_is_read_quickly_and_a_larger_one_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let write = |text: &str| std::fs::write(folder.path().join(DEFAULT), text).unwrap();
        let line = "ARG A \\\n";
        let mut text = line.repeat(MOST_BYTES as usize / line.len());
        write(&text);
        let start = std::time::Instant::now();
        let names = arguments(&read(folder.path(), DEFAULT).unwrap());
        assert!(start.elapsed() < std::time::Duration::from_secs(1), "{:?}", start.elapsed());
        assert!(names.contains("A"));

        text.push_str(line);
        write(&text);
        let error = read(folder.path(), DEFAULT).unwrap_err().public_message();
        assert!(error.contains("larger than 1 MB"), "{error}");
    }
}
