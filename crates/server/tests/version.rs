use std::process::{Command, Output};

fn run(arg: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_podnest-server")).arg(arg).output().unwrap()
}

#[test]
fn prints_its_version() {
    let out = run("--version");
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "podnest-server 0.1.0");
}

#[test]
fn a_mode_that_is_not_built_says_so() {
    let out = run("admin");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stderr).unwrap().contains("not built yet"));
}
