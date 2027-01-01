//! Compares how Podnest puts Compose files together with what Docker Compose makes of them.

use std::{path::Path, process::Command};

use podnest_actions::areas::compose::merge;

/// What Docker Compose understands, with everything written out.
fn understood(folder: &Path, files: &[&str]) -> serde_json::Value {
    let mut command = Command::new("docker");
    command.args(["compose", "--project-name", "shop"]).current_dir(folder);
    for file in files {
        command.args(["-f", file]);
    }
    let out = command.args(["config", "--format", "json"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Each is a first and a second file, as the inside of the service `web`.
const PAIRS: &[(&str, &str)] = &[
    ("image: a", "image: b"),
    ("image: a\ncommand: one two", "command: [three]"),
    ("image: a\nentrypoint: [one]", "entrypoint: two"),
    ("image: a\nenvironment: [A=1, B]", "environment: { A: 2, C: 'x=y' }"),
    ("image: a\nenvironment: { A: 1, B: 2 }", "environment: [B=3]"),
    ("image: a\nlabels: [a=1]", "labels: { a: 2, b: 3 }"),
    ("image: a\nports: ['80:80', '443:443']", "ports: ['80:80', '81:80', '53:53/udp']"),
    ("image: a\nports: ['127.0.0.1:80:80']", "ports: ['80:80']"),
    ("image: a\nports: ['80:80']", "ports: [{ target: 80, published: '80' }]"),
    ("image: a\nexpose: [80]", "expose: [80, 81]"),
    ("image: a\nvolumes: ['./a:/a', 'data:/data']", "volumes: ['./b:/a', './c:/c:ro']"),
    ("image: a\nvolumes: ['${DIR:-./a}:/a']", "volumes: [{ type: bind, source: ./b, target: /a }]"),
    ("image: a\ndepends_on: [db]", "depends_on: { db: { condition: service_healthy } }"),
    ("image: a\ndepends_on: { db: { condition: service_healthy } }", "depends_on: [other]"),
    ("build: ./one", "build: { args: { A: 1 } }"),
    ("build: { context: ., args: [A=1, B=2] }", "build: { args: { B: 3 }, target: x }"),
    ("build: { context: ., args: [A=1] }", "build: ./two"),
    ("image: a\nenv_file: a.env", "env_file: [b.env, a.env]"),
    (
        "image: a\nhealthcheck: { test: one, interval: 5s }",
        "healthcheck: { test: [CMD, two], retries: 3 }",
    ),
    ("image: a\nnetworks: [front]", "networks: { front: { aliases: [x] }, back: }"),
    (
        "image: a\ndeploy: { replicas: 2, labels: [a=1] }",
        "deploy: { resources: { limits: { memory: 1g } } }",
    ),
    ("image: a\nulimits: { nofile: 10, nproc: 5 }", "ulimits: { nofile: { soft: 1, hard: 2 } }"),
    ("image: a\nsecrets: [token]", "secrets: [{ source: token, target: other }, token]"),
    ("image: a\nconfigs: [conf]", "configs: [{ source: conf, target: /conf }]"),
    ("image: a\ntmpfs: /tmp", "tmpfs: [/run, /tmp]"),
    ("image: a\ndns: 1.1.1.1", "dns: [8.8.8.8, 1.1.1.1]"),
    ("image: a\ncap_drop: [ALL]", "cap_drop: [ALL, KILL]"),
    ("image: a\nsysctls: { net.core.somaxconn: 1 }", "sysctls: [net.core.somaxconn=2]"),
    ("image: a\nextra_hosts: ['a:1.1.1.1']", "extra_hosts: ['b:1.1.1.2']"),
    ("image: a\nextra_hosts: { a: 1.1.1.1 }", "extra_hosts: ['b:1.1.1.2', 'c=1.1.1.3']"),
    ("image: a\nextra_hosts: ['a=1.1.1.1']", "extra_hosts: { a: 1.1.1.1, b: 1.1.1.2 }"),
    ("image: a\nextra_hosts: { a: 1.1.1.1, b: 1.1.1.2 }", "extra_hosts: { a: 1.1.1.3 }"),
    ("image: a\nextra_hosts: { a: 1.1.1.1 }", "extra_hosts: { b: [1.1.1.2, 1.1.1.3] }"),
    ("image: a\nextra_hosts: ['a:::1']", "extra_hosts: { b: '::1' }"),
    ("build: { context: ., extra_hosts: { a: 1.1.1.1 } }", "build: { extra_hosts: ['b:1.1.1.2'] }"),
    ("image: a\nprofiles: [x]\nrestart: always", "restart: 'no'"),
];

#[test]
fn files_are_put_together_like_docker_compose_does_it() {
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(folder.path().join(name), text).unwrap();
    for name in ["a.env", "b.env", "token", "conf"] {
        write(name, &format!("FROM={name}\n"));
    }
    let others = "  db: { image: db }\n  other: { image: other }\nvolumes: { data: }\n\
                  networks: { front: , back: }\nsecrets: { token: { file: ./token } }\n\
                  configs: { conf: { file: ./conf } }\n";
    let file = |inside: &str, more: &str| {
        format!("services:\n  web:\n    {}\n{more}", inside.replace('\n', "\n    "))
    };
    // Each call of Docker Compose takes a moment, so they run side by side.
    let wrong: Vec<String> = std::thread::scope(|scope| {
        let all: Vec<_> = PAIRS
            .iter()
            .enumerate()
            .map(|(at, (first, second))| {
                let (folder, file) = (folder.path(), &file);
                scope.spawn(move || {
                    let names =
                        [format!("{at}-a.yaml"), format!("{at}-b.yaml"), format!("{at}-c.yaml")];
                    let files = [file(first, others), file(second, "")];
                    let named: Vec<_> = names.iter().cloned().zip(files).collect();
                    for (name, text) in &named {
                        std::fs::write(folder.join(name), text).unwrap();
                    }
                    let merged = merge(&named).unwrap();
                    std::fs::write(folder.join(&names[2]), &merged).unwrap();
                    let real = understood(folder, &[&names[0], &names[1]]);
                    let ours = understood(folder, &[&names[2]]);
                    // Docker Compose forgives one that is there twice, and Podnest does not.
                    let merged: serde_json::Value = serde_json::from_str(&merged).unwrap();
                    let count = |all: &serde_json::Value, key: &str| {
                        all["services"]["web"][key].as_array().map(Vec::len)
                    };
                    let twice = [
                        "ports",
                        "volumes",
                        "secrets",
                        "configs",
                        "expose",
                        "env_file",
                        "extra_hosts",
                    ]
                    .iter()
                    .any(|key| count(&merged, key) > count(&real, key).or(Some(usize::MAX)));
                    (real != ours || twice).then(|| {
                        format!(
                            "{first}\n+ {second}\nreal {}\nours {}\n",
                            real["services"]["web"], ours["services"]["web"]
                        )
                    })
                })
            })
            .collect();
        all.into_iter().filter_map(|one| one.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
