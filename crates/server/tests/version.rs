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
fn modes_that_are_not_built_say_so() {
    for mode in ["web", "engine", "admin"] {
        let out = run(mode);
        assert_eq!(out.status.code(), Some(1), "{mode}");
        assert!(String::from_utf8(out.stderr).unwrap().contains("not built yet"), "{mode}");
    }
}
