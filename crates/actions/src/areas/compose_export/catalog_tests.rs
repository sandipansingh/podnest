//! Every one-click service in the catalog becomes files that Docker Compose reads the same way.

use std::{collections::BTreeMap, path::Path, process::Command};

use podnest_core::Secret;
use podnest_db::Db;
use serde_json::{Value, json};

use super::{
    super::{
        compose::{Project, Stack, Web},
        templates::{Definition, Fill, Values},
    },
    Including,
    tests::Shop,
};

/// Each group is one environment. In one alone, looking for all secrets everywhere takes minutes.
const IN_ONE: usize = 40;

fn definition(folder: &Path) -> Definition {
    let text = std::fs::read_to_string(folder.join("template.json")).unwrap();
    let mut json: Value = serde_json::from_str(&text).unwrap();
    json["compose"] = json!(std::fs::read_to_string(folder.join("compose.yaml")).unwrap());
    Definition::read(&json.to_string()).unwrap()
}

/// As if a person had installed it, with an odd value for everything that must be filled in.
fn stack(template: &Definition) -> Option<Stack> {
    let needed = template.variables.iter().filter(|var| var.is_input() && var.required);
    let given: Values =
        needed.map(|var| (var.name.clone(), Secret::from("given-9f$x\"'\\ y"))).collect();
    let fill = Fill {
        seed: &Secret::from("seed"),
        now_ms: 1_800_000_000_000,
        domain: &|name| format!("{}.example.com", name.to_lowercase().replace('_', "-")),
        given: &given,
        kept: &Values::new(),
    };
    let filled = fill.render(template).ok()?;
    let mut stack = Stack::new(&template.compose);
    stack.env = filled.env;
    stack.files = filled.files;
    stack.web = template.web.iter().map(|web| Web::new(&web.service, web.port)).collect();
    stack.web.dedup_by(|a, b| a == b);
    let env = |name: &str| stack.env.get(name).map(|value| value.expose().to_owned());
    // The owner of the install agreed to the folders.
    stack.server_folders = Project::read(&template.compose, &env).ok()?.server_folders();
    Some(stack)
}

/// What is wrong, and how many services and env vars are right.
async fn check(templates: &[Definition]) -> (Vec<String>, [usize; 2]) {
    let folder = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}/podnest.db", folder.path().display());
    let shop = Shop::new(Db::connect(&url).await.unwrap()).await;
    let (mut wrong, mut right) = (Vec::new(), [0, 0]);
    let mut stacks = BTreeMap::new();
    for template in templates {
        // Podnest does not install it either, most often because it wants to control the server.
        let Some(stack) = stack(template) else { continue };
        if let Err(error) = stack.check() {
            wrong.push(format!("{}: refused, {error}", template.slug));
            continue;
        }
        shop.stack(&template.slug, stack.clone()).await;
        stacks.insert(template.slug.clone(), stack);
    }
    let files = shop.export_including(Including { stacks: true, secrets: true }).await;
    for line in files["README.md"].lines().filter(|line| line.contains("is not in the export")) {
        wrong.push(line.to_owned());
    }
    for (path, text) in &files {
        let path = folder.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let open: String = files
        .iter()
        .filter(|(path, _)| !path.ends_with("/.env"))
        .map(|(_, text)| &**text)
        .collect();
    let out = Command::new("docker")
        .args(["compose", "config", "--format=json"])
        .current_dir(folder.path().join("production"))
        .output()
        .unwrap();
    if !out.status.success() {
        wrong.push(String::from_utf8_lossy(&out.stderr).into_owned());
        return (wrong, right);
    }
    let read: Value = serde_json::from_slice(&out.stdout).unwrap();
    for template in templates {
        let Some(stack) = stacks.get(&template.slug) else { continue };
        for var in template.variables.iter().filter(|var| var.make.is_some()) {
            let value = stack.env.get(&var.name).map(Secret::expose).unwrap_or_default();
            if value.len() >= 16
                && !value.contains("example.com")
                && open.contains(value)
                && var.looks_secret()
            {
                wrong.push(format!("{}: {} is in the files", template.slug, var.name));
            }
        }
        let env = |name: &str| stack.env.get(name).map(|value| value.expose().to_owned());
        let project = Project::read(&template.compose, &env).unwrap();
        for (name, service) in &project.services {
            right[0] += 1;
            let here = &read["services"][format!("{}--{name}", template.slug)];
            for (key, value) in &service.env {
                // It prints them so that they can be read again.
                let found = here["environment"][key].as_str().map(|text| text.replace("$$", "$"));
                if found.as_deref() != Some(value.expose()) {
                    wrong.push(format!("{} {name}: {key} is another value", template.slug));
                } else {
                    right[1] += 1;
                }
            }
            let words = |key: &str| {
                let words = here[key].as_array()?.iter();
                Some(
                    words.map(|word| word.as_str().unwrap().replace("$$", "$")).collect::<Vec<_>>(),
                )
            };
            for (key, own) in [("command", &service.command), ("entrypoint", &service.entrypoint)] {
                if words(key) != *own {
                    wrong.push(format!("{} {name}: another {key}", template.slug));
                }
            }
        }
    }
    (wrong, right)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_whole_catalog_can_be_exported() {
    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/catalog");
    let folders = std::fs::read_dir(catalog).unwrap().flatten();
    let mut all: Vec<_> = folders.map(|folder| definition(&folder.path())).collect();
    all.sort_by(|a, b| a.slug.cmp(&b.slug));
    assert!(all.len() > 900);
    let groups = all.chunks(IN_ONE).map(<[_]>::to_vec);
    let checks: Vec<_> =
        groups.map(|group| tokio::spawn(async move { check(&group).await })).collect();
    let (mut wrong, mut right) = (Vec::new(), [0, 0]);
    for check in checks {
        let (found, [services, vars]) = check.await.unwrap();
        wrong.extend(found);
        right = [right[0] + services, right[1] + vars];
    }
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), all.len(), wrong.join("\n"));
    // Else the test would also pass if nothing was exported.
    assert!(right[0] > 1500 && right[1] > 5000, "{right:?}");
}
