//! Finds out whether an app's folder misses files that lie above it. A build gets only that folder,
//! so an app that shares packages with others in its repository cannot install them.

use std::path::{Component, Path};

const LOCKS: [&str; 5] =
    ["pnpm-lock.yaml", "yarn.lock", "package-lock.json", "bun.lock", "bun.lockb"];
const WORKSPACE: &str = "pnpm-workspace.yaml";

/// What to tell a person in the build log, before the build fails with a message that does not
/// name the reason.
pub fn hint(code: &Path, root_dir: &str) -> Option<String> {
    let mut steps = Vec::new();
    for step in Path::new(root_dir.trim_start_matches('/')).components() {
        match step {
            Component::Normal(step) => steps.push(step),
            Component::CurDir => {}
            // The build says what is wrong with it.
            _ => return None,
        }
    }
    let has = |steps: &[_], name: &str| {
        code.join(steps.iter().collect::<std::path::PathBuf>()).join(name).is_file()
    };
    let own_lock = LOCKS.iter().any(|name| has(&steps, name));
    if steps.is_empty() || own_lock || !has(&steps, "package.json") {
        return None;
    }
    let above = (0..steps.len()).rev().map(|length| &steps[..length]);
    let name =
        above.flat_map(|above| LOCKS.iter().chain([&WORKSPACE]).map(move |name| (above, name)));
    let (_, name) = name.into_iter().find(|(above, name)| has(above, name))?;
    Some(format!(
        "{name} is above the folder {root_dir}, and the build gets only that folder. If packages are \
         missing, leave the folder of the app empty and set its build and start commands instead"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(files: &[&str]) -> tempfile::TempDir {
        let code = tempfile::tempdir().unwrap();
        for file in files {
            let file = code.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        code
    }

    #[test]
    fn names_a_lock_file_that_the_build_does_not_get() {
        let shop = code(&["pnpm-lock.yaml", "pnpm-workspace.yaml", "apps/web/package.json"]);
        for folder in ["apps/web", "/apps/web/", "./apps/web"] {
            let hint = hint(shop.path(), folder).unwrap();
            assert!(hint.starts_with("pnpm-lock.yaml is above the folder"), "{hint}");
        }
        let nearer = code(&["yarn.lock", "apps/package-lock.json", "apps/web/package.json"]);
        assert!(hint(nearer.path(), "apps/web").unwrap().starts_with("package-lock.json"));
        let workspace = code(&["pnpm-workspace.yaml", "apps/web/package.json"]);
        assert!(hint(workspace.path(), "apps/web").unwrap().starts_with("pnpm-workspace.yaml"));
    }

    #[test]
    fn says_nothing_about_an_app_that_has_all_it_needs() {
        let own = code(&["yarn.lock", "apps/web/package.json", "apps/web/package-lock.json"]);
        assert_eq!(hint(own.path(), "apps/web"), None);
        let all = code(&["yarn.lock", "package.json", "apps/api/go.mod"]);
        for folder in ["", "/", ".", "apps/api", "apps/gone", "../x"] {
            assert_eq!(hint(all.path(), folder), None, "{folder}");
        }
        assert_eq!(hint(code(&["apps/web/package.json"]).path(), "apps/web"), None);
    }
}
