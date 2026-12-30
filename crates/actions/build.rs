//! Finds the folders of the areas, so that adding one changes no shared file.
//!
//! Every folder below `src/<root>` that has a `mod.rs` becomes a public module. `crates/api` uses
//! this file too, and there every module has a function `routes()`.

use std::{env, fmt::Write, fs, path::Path};

fn main() {
    let api = env::var("CARGO_PKG_NAME").unwrap() == "podnest-api";
    let root = if api { "routes" } else { "areas" };
    let folder = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("src").join(root);
    let mut code = String::new();
    let mut areas = Vec::new();
    collect(&folder, "", &mut code, &mut areas);
    if api {
        let calls: String = areas.iter().map(|area| format!("{area}::routes(), ")).collect();
        writeln!(code, "pub fn all() -> Vec<crate::Routes> {{ vec![{calls}] }}").unwrap();
    }
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("areas.rs"), code).unwrap();
}

fn collect(folder: &Path, within: &str, code: &mut String, areas: &mut Vec<String>) {
    println!("cargo::rerun-if-changed={}", folder.display());
    let mut entries: Vec<_> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap()).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries.iter().filter(|entry| entry.path().is_dir()) {
        let name = entry.file_name().into_string().unwrap();
        let file = entry.path().join("mod.rs");
        if file.exists() {
            writeln!(code, "#[path = {:?}] pub mod {name};", file.to_str().unwrap()).unwrap();
            areas.push(format!("{within}{name}"));
        } else {
            // A folder that only groups others, such as `auth`.
            writeln!(code, "pub mod {name} {{").unwrap();
            collect(&entry.path(), &format!("{within}{name}::"), code, areas);
            writeln!(code, "}}").unwrap();
        }
    }
}
