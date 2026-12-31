//! Puts the one-click services that passed their start test into the program.

#[path = "src/templates/collect.rs"]
mod collect;

use std::{env, fs, path::Path};

fn main() {
    let folder = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../templates");
    println!("cargo::rerun-if-changed=src/templates/collect.rs");
    for part in ["catalog", "checks"] {
        println!("cargo::rerun-if-changed={}", folder.join(part).display());
    }
    let templates = collect::collect(&folder).unwrap();
    // One per line. JSON never holds a line break itself.
    let file = Path::new(&env::var("OUT_DIR").unwrap()).join("templates.jsonl");
    fs::write(file, templates.join("\n")).unwrap();
}
