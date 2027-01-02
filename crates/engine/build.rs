//! Puts the one-click services that passed their start test into the program, and the tiny program
//! for Caddy's container.

#[path = "src/templates/collect.rs"]
mod collect;

use std::{env, fs, path::Path, process::Command};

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

    newest();
}

/// See `src/routes/newest/main.rs`. It is a program of its own, because it runs in another container.
fn newest() {
    const SOURCE: &str = "src/routes/newest/main.rs";
    println!("cargo::rerun-if-changed={SOURCE}");
    let to = Path::new(&env::var("OUT_DIR").unwrap()).join("newest");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "linux" {
        // `engine` runs only on Linux, but the code can be checked elsewhere.
        return fs::write(to, []).unwrap();
    }
    let mut rustc = Command::new(env::var("RUSTC").unwrap());
    rustc.args(["--edition", "2024", "--crate-name", "newest", "-C", "opt-level=s"]);
    rustc.args(["-C", "panic=abort", "-C", "strip=symbols", "-C", "relocation-model=static"]);
    for no_library in ["-nostartfiles", "-nostdlib", "-static"] {
        rustc.args(["-C", &format!("link-arg={no_library}")]);
    }
    rustc.args(["--target", &env::var("TARGET").unwrap(), SOURCE, "-o"]).arg(to);
    assert!(rustc.status().unwrap().success(), "the program for Caddy's container was not made");
}
