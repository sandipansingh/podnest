use super::*;

fn row(value: Value) -> Row {
    let Value::Object(fields) = value else { panic!("{value}") };
    Row(fields)
}

fn one(fill: impl FnOnce(&mut Install, Value)) -> FoundService {
    let project = json!({ "name": "Shop", "environments": [{ "id": 1, "name": "production" }] });
    let mut install = Install { projects: vec![row(project)], ..Default::default() };
    fill(&mut install, json!({ "uuid": "abc", "name": "One", "environment_id": 1 }));
    describe(&install).projects.remove(0).environments.remove(0).services.remove(0)
}

fn with(mut base: Value, fields: Value) -> Row {
    base.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    row(base)
}

fn app_with(fields: Value) -> FoundService {
    one(|install, base| install.applications.push(with(base, fields)))
}

fn database_with(fields: Value) -> FoundService {
    one(|install, base| install.databases.push(with(base, fields)))
}

fn source_of(service: &FoundService) -> Option<&SourceSpec> {
    match &service.what {
        What::App { source, .. } | What::Compose { source, .. } => source.as_ref(),
        other => panic!("{other:?}"),
    }
}

fn settings_of(service: &FoundService) -> Value {
    match &service.what {
        What::App { settings, .. } => json!(settings),
        other => panic!("{other:?}"),
    }
}

fn noted(service: &FoundService, text: &str) -> bool {
    service.notes.iter().any(|note| note.contains(text))
}

#[test]
fn every_way_to_name_a_repository_is_understood() {
    let git = [
        json!({ "kind": "GithubApp", "id": 4, "html_url": "https://git.corp.example", "is_public": false }),
        json!({ "kind": "GitlabApp", "id": 4, "html_url": "https://gitlab.com", "is_public": false }),
    ];
    for (repo, source_type, source_id, kind, expected) in [
        ("a/b", Value::Null, 0, SourceKind::Github, "a/b"),
        ("a/b.git", "App\\Models\\GithubApp".into(), 0, SourceKind::Github, "a/b"),
        ("https://github.com/a/b.git", Value::Null, 0, SourceKind::Github, "a/b"),
        (
            "a/b",
            "App\\Models\\GithubApp".into(),
            4,
            SourceKind::Git,
            "https://git.corp.example/a/b.git",
        ),
        (
            "a/b/c",
            "App\\Models\\GitlabApp".into(),
            4,
            SourceKind::Git,
            "https://gitlab.com/a/b/c.git",
        ),
        ("git@git.example:a/b.git", Value::Null, 0, SourceKind::Git, "git@git.example:a/b.git"),
        ("ssh://git@h:22/a", Value::Null, 0, SourceKind::Git, "ssh://git@h:22/a"),
    ] {
        let service = one(|install, base| {
            install.git = git.iter().cloned().map(row).collect();
            let fields = json!({
                "git_repository": repo, "source_type": source_type, "source_id": source_id,
            });
            install.applications.push(with(base, fields));
        });
        let source = source_of(&service).unwrap();
        assert_eq!((source.kind, source.repo.as_deref()), (kind, Some(expected)), "{repo}");
        assert_eq!(noted(&service, "its own access"), source_id == 4, "{repo}");
    }
    let service = app_with(json!({ "git_repository": "a/b", "source_type": "x\\GiteaApp" }));
    assert!(source_of(&service).is_none() && noted(&service, "Gitea"));
}

#[test]
fn a_login_in_a_git_address_is_taken_out() {
    for (address, expected) in [
        ("https://user:hunter2@h.example/a.git", "https://h.example/a.git"),
        ("https://hunter2@h.example/a.git", "https://h.example/a.git"),
        ("https://user:hun@ter2@h.example/a", "https://h.example/a"),
        ("ssh://git:hunter2@h.example/a", "ssh://git@h.example/a"),
    ] {
        let service = app_with(json!({ "git_repository": address }));
        assert_eq!(source_of(&service).unwrap().repo.as_deref(), Some(expected));
        assert!(noted(&service, "taken out"));
    }
    let same = "https://h.example/a@b";
    assert_eq!(without_login(same), (same.to_owned(), false));
}

#[test]
fn images_keep_their_tag_or_hash() {
    for (tag, expected) in [
        (json!("2.1"), "r.example/a:2.1"),
        (json!("sha256-abc"), "r.example/a@sha256:abc"),
        (Value::Null, "r.example/a"),
    ] {
        let service = app_with(json!({
            "build_pack": "dockerimage", "docker_registry_image_name": "r.example/a",
            "docker_registry_image_tag": tag,
        }));
        let source = source_of(&service).unwrap();
        assert_eq!((source.kind, source.repo.as_deref()), (SourceKind::Image, Some(expected)));
    }
}

#[test]
fn limits_are_read_in_every_unit() {
    for (memory, cpu, expected) in [
        ("0", "0", (None, None)),
        ("512m", "0.5", (Some(512), Some(500))),
        ("1G", "2", (Some(1024), Some(2000))),
        ("1.5gb", "", (Some(1536), None)),
        ("536870912", "0", (Some(512), None)),
    ] {
        let mut notes = Vec::new();
        let row = row(json!({ "limits_memory": memory, "limits_cpus": cpu }));
        assert_eq!(limits(&row, 16, &mut notes), expected, "{memory}");
        assert!(notes.is_empty(), "{notes:?}");
    }
    for odd in ["1m", "lots", "-5m", "nan", "infg", "5x"] {
        let mut notes = Vec::new();
        assert_eq!(limits(&row(json!({ "limits_memory": odd })), 16, &mut notes), (None, None));
        assert_eq!(notes.len(), 1, "{odd}");
    }
}

#[test]
fn builds_become_what_podnest_has() {
    let service = app_with(json!({
        "build_pack": "static", "publish_directory": "/dist/", "ports_exposes": "80",
        "settings": { "is_spa": true },
    }));
    assert_eq!(settings_of(&service), json!({ "build": { "method": "static", "dir": "dist" } }));
    assert!(noted(&service, "first page"));

    let service = app_with(json!({
        "build_pack": "nixpacks", "ports_exposes": "8080, 9000", "start_command": "node x.js",
        "pre_deployment_command": "echo old", "post_deployment_command": "node warm.js",
        "install_command": "npm ci", "build_command": "npm run x",
        "envs": [
            { "key": "NIXPACKS_NODE_VERSION", "value": "22" },
            { "key": "NIXPACKS_BUILD_CMD", "value": "npm run old" },
        ],
    }));
    let expected = json!({
        "build": { "method": "nixpacks" }, "port": 8080, "start_command": "node x.js",
        "after_live_command": "node warm.js",
    });
    assert!(noted(&service, "ran in the old version"));
    assert_eq!(settings_of(&service), expected);
    let names = |service: &FoundService| -> Vec<String> {
        service.env.iter().map(|var| var.name.clone()).collect()
    };
    let all = ["NIXPACKS_INSTALL_CMD", "NIXPACKS_BUILD_CMD", "NIXPACKS_NODE_VERSION"];
    assert_eq!(names(&service), all);
    assert_eq!(service.env[1].value.expose(), "npm run x");
    assert!(noted(&service, "several ports") && !noted(&service, "Railpack"));

    let service = app_with(json!({
        "build_pack": "newer-secret", "ports_exposes": "80",
        "envs": [{ "key": "NIXPACKS_NODE_VERSION", "value": "22" }],
    }));
    assert_eq!(settings_of(&service)["build"], json!({ "method": "railpack" }));
    assert!(names(&service).is_empty());
    assert!(noted(&service, "Here Railpack builds it") && !noted(&service, "newer-secret"));

    let service = app_with(json!({
        "build_pack": "railpack", "install_command": "npm ci",
        "envs": [{ "key": "NIXPACKS_NODE_VERSION", "value": "22" }],
    }));
    assert_eq!(settings_of(&service)["build"], json!({ "method": "railpack" }));
    assert_eq!(names(&service), ["RAILPACK_INSTALL_CMD"]);
    assert!(noted(&service, "NIXPACKS_NODE_VERSION is left out"));
}

#[test]
fn a_dockerfile_written_in_coolify_comes_over() {
    let text = "FROM alpine:3 AS web\nENV TOKEN=hunter2\nFROM web";
    let service = app_with(json!({
        "build_pack": "dockerfile", "dockerfile": text, "dockerfile_location": "/other/Dockerfile",
        "dockerfile_target_build": "web", "git_repository": "coollabsio/coolify",
        "ports_exposes": "3000",
    }));
    let What::App { source, dockerfile, .. } = &service.what else { panic!() };
    assert!(source.is_none());
    assert_eq!(dockerfile.as_ref().unwrap().expose(), text);
    // There is only this one file, so its place does not count.
    let build = json!({ "method": "dockerfile", "path": "Dockerfile", "stage": "web" });
    assert_eq!(settings_of(&service), json!({ "build": build, "port": 3000 }));
    assert!(!format!("{:?}", service.notes).contains("hunter2"));

    for (kind, text) in [("dockerfile", Value::Null), ("nixpacks", "FROM scratch".into())] {
        let service = app_with(json!({
            "build_pack": kind, "dockerfile": text, "git_repository": "a/b",
        }));
        let What::App { source, dockerfile, .. } = &service.what else { panic!() };
        assert!(source.is_some() && dockerfile.is_none(), "{kind}");
    }
}

#[test]
fn a_stage_comes_over_if_it_is_a_name() {
    for (stage, expected) in [("web", Some("web")), ("$hunter2", None)] {
        let service = app_with(json!({
            "build_pack": "dockerfile", "dockerfile_target_build": stage, "git_repository": "a/b",
        }));
        let build = &settings_of(&service)["build"];
        assert_eq!(build["stage"].as_str(), expected);
        assert_eq!(noted(&service, "stage"), expected.is_none());
        assert!(!noted(&service, "hunter2"));
    }
}

#[test]
fn an_app_keeps_its_number_of_copies() {
    for (there, ports, expected, note) in [
        (1, Value::Null, None, None),
        (3, Value::Null, Some(3), None),
        (50, Value::Null, Some(10), Some("at most 10")),
        (3, "8080:80".into(), None, Some("ports of the server")),
    ] {
        let service = app_with(json!({
            "git_repository": "a/b", "swarm_replicas": there, "ports_mappings": ports,
        }));
        assert_eq!(settings_of(&service)["copies"].as_u64(), expected, "{there}");
        assert_eq!(noted(&service, &format!("{there} copies")), note.is_some());
        assert!(note.is_none_or(|note| noted(&service, note)), "{:?}", service.notes);
    }
}

#[test]
fn labels_with_a_password_turn_the_gate_on() {
    let auth = "traefik.enable=true\ntraefik.http.middlewares.a.basicauth.users=me:x";
    for labels in [auth.to_owned(), BASE64_STANDARD.encode(auth)] {
        assert!(app_with(json!({ "custom_labels": labels })).protected);
    }
    let plain = BASE64_STANDARD.encode("traefik.http.middlewares.a.compress=true");
    assert!(!app_with(json!({ "custom_labels": plain })).protected);
}

#[test]
fn an_older_coolify_tells_less() {
    let service = app_with(json!({ "git_repository": "a/b" }));
    assert!(noted(&service, "which storage") && noted(&service, "scheduled tasks"));
    assert!(service.old_address.as_deref() == Some("abc"));
    let service = app_with(json!({
        "git_repository": "a/b", "tasks": [], "custom_network_aliases": "shop-web, other",
        "storages": { "persistent_storages": [], "file_storages": [] },
    }));
    assert_eq!(service.notes, [] as [&str; 0]);
    assert_eq!(service.old_address.as_deref(), Some("shop-web"));
}

#[test]
fn versions_and_other_images_are_told_apart() {
    let text = |text: &str| Some(text.to_owned());
    for (image, expected) in [
        ("postgres:17-alpine", (text("17-alpine"), None)),
        ("docker.io/library/postgres:16", (text("16"), None)),
        ("postgres", (None, None)),
        ("", (None, None)),
        ("postgis/postgis:17-3.5", (text("17-3.5"), text("postgis/postgis:17-3.5"))),
        ("h:5000/postgres", (None, text("h:5000/postgres"))),
        ("postgres:17@sha256:ab", (text("17"), text("postgres:17@sha256:ab"))),
    ] {
        assert_eq!(version(image, "postgres"), expected, "{image}");
    }
}

/// A Coolify since 2026 makes Valkey when a person asks for Redis.
#[test]
fn valkey_that_is_called_redis_stays_valkey() {
    for (image, engine, version) in [
        ("valkey/valkey:9-alpine", "valkey", "9-alpine"),
        ("docker.io/valkey/valkey:8.1", "valkey", "8.1"),
        ("redis:7.2", "redis", "7.2"),
    ] {
        let service = database_with(json!({
            "database_type": "standalone-redis", "redis_password": "x", "image": image,
        }));
        let What::Database { engine: got, version: tag, limits, username, .. } = &service.what
        else {
            panic!("{service:?}")
        };
        assert_eq!((got.as_str(), tag.as_deref()), (engine, Some(version)), "{image}");
        assert_eq!((limits.image.as_deref(), username.as_deref()), (None, Some("default")));
    }
}

/// Where PostgreSQL keeps its data depends on its version.
#[test]
fn the_version_of_an_own_image_is_found_in_its_name() {
    for (image, version) in [
        ("pgvector/pgvector:pg17", Some("17")),
        ("pgvector/pgvector:0.8.1-pg18", Some("18")),
        ("postgis/postgis:16-3.5", Some("16-3.5")),
        ("postgres:17-alpine", Some("17-alpine")),
        ("me/shop-db", None),
    ] {
        let found = database_with(json!({
            "database_type": "standalone-postgresql", "postgres_user": "shop",
            "postgres_password": "x", "image": image,
        }));
        let What::Database { version: got, .. } = &found.what else { panic!("{found:?}") };
        assert_eq!(got.as_deref(), version, "{image}");
    }
}

#[test]
fn a_database_without_a_readable_password_is_left_out() {
    for fields in [
        json!({ "database_type": "standalone-mysql", "mysql_password": null }),
        json!({ "database_type": "standalone-redis", "envs": [
            { "key": "REDIS_PASSWORD", "is_shown_once": true },
        ] }),
        json!({ "database_type": "standalone-sqlite" }),
        json!({ "database_type": "something new" }),
    ] {
        let service = database_with(fields);
        assert!(matches!(service.what, What::LeftOut { .. }), "{service:?}");
    }
}

#[test]
fn addresses_keep_their_path_and_port() {
    let mut notes = Vec::new();
    let text = "https://a.example:3000/api, http://b.example,nonsense,https://x.1.2.3.4.sslip.io";
    let found = domains(Some(text), Some("web"), &mut notes);
    let found: Vec<_> = found.iter().map(|one| (&*one.host, &*one.path, one.port)).collect();
    assert_eq!(found, [("a.example", "/api", Some(3000)), ("b.example", "/", None)]);
    assert_eq!(notes.len(), 1);
}

#[test]
fn an_address_says_that_its_path_is_no_longer_cut_off() {
    let note = "before the app saw it";
    let app = |address: &str, settings: Value| {
        app_with(json!({ "git_repository": "a/b", "fqdn": address, "settings": settings }))
    };
    let found = app("https://a.example/api,https://b.example", json!({}));
    assert!(noted(&found, note) && noted(&found, "a.example/api"), "{:?}", found.notes);
    assert!(!noted(&found, "b.example"), "{:?}", found.notes);
    let on = json!({ "is_stripprefix_enabled": true });
    assert!(noted(&app("https://a.example/api", on), note));
    let off = json!({ "is_stripprefix_enabled": false });
    assert!(!noted(&app("https://a.example/api", off.clone()), note));
    assert!(!noted(&app("https://a.example", json!({})), note));
    assert!(!noted(&app("https://x.1.2.3.4.sslip.io/api", json!({})), note));

    // The parts of a Compose project.
    let stack = |settings: Value| {
        app_with(json!({
            "git_repository": "a/b", "build_pack": "dockercompose", "settings": settings,
            "docker_compose_domains": json!({ "web": { "domain": "https://a.example:81/api" } }).to_string(),
        }))
    };
    assert!(noted(&stack(json!({})), note) && !noted(&stack(off), note));

    // In a one-click service, each part has its own switch.
    let found = service_with(json!({ "docker_compose_raw": "services: {}", "applications": [
        { "name": "web", "fqdn": "https://a.example/api" },
        { "name": "docs", "fqdn": "https://b.example/docs", "is_stripprefix_enabled": false },
    ] }));
    assert!(noted(&found, "a.example/api") && !noted(&found, "b.example"), "{:?}", found.notes);
}

#[test]
fn every_kind_of_database_has_its_login() {
    use podnest_integrations::{Settings, databases::DatabaseEngine, open};

    for kind in &KINDS {
        let mut fields = json!({ "database_type": kind.theirs });
        fields[kind.password] = "x".into();
        if !kind.username.is_empty() {
            fields[kind.username] = "shop".into();
        }
        let found = database_with(fields);
        let What::Database { engine, username, .. } = &found.what else { panic!() };
        assert!(open::<dyn DatabaseEngine>(engine, Settings::new()).is_ok(), "{engine}");
        let expected = if kind.username.is_empty() { "default" } else { "shop" };
        assert_eq!(username.as_deref(), Some(expected), "{engine}");
    }
}

#[test]
fn only_code_from_git_gets_the_note_about_submodules() {
    let settings = json!({ "is_git_submodules_enabled": true });
    for (kind, dockerfile, expected) in [
        ("dockerfile", Value::Null, true),
        ("dockerfile", "FROM scratch".into(), false),
        ("dockerimage", Value::Null, false),
    ] {
        let app = app_with(json!({
            "git_repository": "a/b", "build_pack": kind, "dockerfile": dockerfile,
            "docker_registry_image_name": "nginx", "settings": settings,
        }));
        assert_eq!(noted(&app, "submodules"), expected, "{kind}");
    }
}

#[test]
fn no_token_stays_in_a_git_address() {
    let clean = "https://git.example.com/o/shop.git";
    for (address, expected) in [
        ("https://me:s3cr3t@git.example.com/o/shop.git", clean),
        ("https://git.example.com/o/shop.git?private_token=s3cr3t", clean),
        ("https://me:s3/cr3t@git.example.com/o/shop.git", clean),
        ("me:s3cr3t@git.example.com/o/shop.git", "git.example.com/o/shop.git"),
        ("o/shop?private_token=s3cr3t", "o/shop"),
    ] {
        let found = app_with(json!({ "git_repository": address }));
        assert_eq!(source_of(&found).unwrap().repo.as_deref(), Some(expected), "{address}");
        assert!(noted(&found, "password or token"), "{address}");
    }
    let found = one(|install, base| {
        install.git.push(row(json!({
            "kind": "GitlabApp", "id": 4, "html_url": "https://me:s3cr3t@git.example.com/",
        })));
        let fields = json!({
            "git_repository": "o/shop", "source_type": "App\\Models\\GitlabApp", "source_id": 4,
        });
        install.applications.push(with(base, fields));
    });
    assert_eq!(source_of(&found).unwrap().repo.as_deref(), Some(clean));
    assert!(noted(&found, "password or token"));
}

#[test]
fn an_environment_that_is_listed_twice_counts_once() {
    let environments = vec![json!({ "id": 1, "name": "e" }); 1000];
    let project = json!({ "name": "Shop", "environments": environments });
    let other = json!({ "name": "Other", "environments": [{ "id": 1, "name": "e" }] });
    let mut install = Install { projects: vec![row(project), row(other)], ..Default::default() };
    install.services.push(row(json!({ "uuid": "a", "environment_id": 1 })));
    let found = describe(&install);
    assert_eq!(found.projects.len(), 1);
    assert_eq!(found.projects[0].environments.len(), 1);
    assert_eq!(found.projects[0].environments[0].services.len(), 1);
}

#[test]
fn a_long_text_is_not_copied_many_times() {
    let long = "x".repeat(100_000);
    let addresses = vec!["https://a.example.com"; 1000].join(",");
    let stacks = json!({ &long: { "domain": addresses } }).to_string();
    let found = app_with(json!({
        "build_pack": "dockercompose", "docker_compose_domains": stacks, "git_repository": "a/b",
        "watch_paths": "a\n".repeat(100_000),
    }));
    assert_eq!(found.domains.len(), MOST_ADDRESSES);
    assert!(found.domains.iter().all(|domain| domain.service.is_none()));
    assert!(noted(&found, "first 100 addresses"));
    assert_eq!(source_of(&found).unwrap().watch_paths.len(), MOST_PATHS);

    let stacks = json!({ "web": { "domain": "x".repeat(LONGEST_JSON) } }).to_string();
    let found =
        app_with(json!({ "build_pack": "dockercompose", "docker_compose_domains": stacks }));
    assert!(found.domains.is_empty() && noted(&found, "too many addresses"));

    let found = one(|install, base| {
        let web = format!("https://{long}.example.com");
        install.git.push(row(json!({ "kind": "GithubApp", "id": 4, "html_url": web })));
        let fields = json!({
            "git_repository": "o/shop", "source_type": "App\\Models\\GithubApp", "source_id": 4,
        });
        install.applications.push(with(base, fields));
    });
    assert!(source_of(&found).unwrap().repo.as_ref().unwrap().len() < 100);
}

fn service_with(fields: Value) -> FoundService {
    one(|install, base| install.services.push(with(base, fields)))
}

fn stack_in(service: &FoundService) -> &Stack {
    match &service.what {
        What::Compose { stack, .. } => stack,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_one_click_service_becomes_a_compose_project() {
    let text = "services:\n  my-app:\n    image: x\n    exclude_from_hc: true\n    environment:\n      \
                - SERVICE_URL_MY_APP_3000\n      - KEY=$KEY\n  db:\n    image: y\n    volumes: [data:/data]\n";
    let found = service_with(json!({
        "service_type": "umami", "docker_compose_raw": text,
        "applications": [
            { "name": "my-app", "fqdn": "https://a.example.com,https://b.example.com:8080" },
            { "name": "free", "fqdn": "https://x.1.2.3.4.sslip.io:90" },
            { "name": "none", "fqdn": null },
        ],
        "envs": [
            { "key": "SERVICE_URL_MY_APP", "value": "https://a.example.com" },
            { "key": "KEY", "value": "s3cr3t" },
            { "key": "OTHER", "value": "s3cr3t" },
        ],
        "storages": { "persistent_storages": [{ "name": "abc_data", "mount_path": "/data" }], "file_storages": [
            { "fs_path": "/data/coolify/services/abc/config/a.conf", "mount_path": "/a", "content": "s3cr3t" },
            { "fs_path": "/data/coolify/services/abc/lost.conf", "mount_path": "/b", "content": null },
            { "fs_path": "/data/coolify/services/abc/dir", "mount_path": "/c", "is_directory": true },
            { "fs_path": "/data/coolify/services/abc/../../up", "mount_path": "/up", "content": "s3cr3t" },
            { "fs_path": "/etc/hosts", "mount_path": "/hosts", "content": "s3cr3t" },
        ] },
    }));
    let stack = stack_in(&found);
    assert_eq!(
        stack.compose.expose(),
        text.replace("    exclude_from_hc: true\n", "") + "volumes:\n  data:\n"
    );
    let web = [Web::new("my-app", 3000), Web::new("my-app", 8080), Web::new("free", 90)];
    assert_eq!(stack.web, web);
    assert_eq!(stack.files.keys().collect::<Vec<_>>(), ["config/a.conf"]);
    let left: Vec<_> = found.mounts.iter().map(|mount| mount.path.as_str()).collect();
    assert_eq!(left, ["/up", "/hosts"]);
    assert_eq!(found.old_address.as_deref(), Some("abc"));
    for note in
        ["list of templates", "lost.conf", "SERVICE_URL_MY_APP", "not in the file: OTHER", "sslip"]
    {
        assert!(noted(&found, note), "{note}: {:?}", found.notes);
    }
    assert!(!format!("{:?}", found.notes).contains("s3cr3t"));

    let own = service_with(json!({ "docker_compose_raw": "services: {}" }));
    assert!(!noted(&own, "list of templates"));
}

#[test]
fn a_stack_from_git_keeps_its_folder_and_file() {
    let found = app_with(json!({
        "git_repository": "a/b", "git_branch": "main", "build_pack": "dockercompose",
        "base_directory": "/deploy", "docker_compose_location": "/compose.prod.yaml",
        "docker_compose_raw": "services:\n  web:\n    image: x\n    exclude_from_hc: true\n",
        "docker_compose_domains": json!({ "web": { "domain": "https://a.example.com:81" } }).to_string(),
        "settings": { "is_auto_deploy_enabled": false },
        "storages": { "persistent_storages": [], "file_storages": [
            { "fs_path": "/data/coolify/applications/abc/a.conf", "mount_path": "/a", "content": "x" },
        ] },
    }));
    let What::Compose { stack, source, auto_deploy } = &found.what else { panic!() };
    assert_eq!(source.as_ref().unwrap().root_dir, "deploy");
    assert_eq!(stack.path.as_deref(), Some("compose.prod.yaml"));
    assert_eq!(stack.web, [Web::new("web", 81)]);
    assert!(!auto_deploy && stack.compose.expose().is_empty() && stack.files.is_empty());
    assert_eq!(found.mounts.len(), 1);
    assert!(noted(&found, "exclude_from_hc"));
}

fn task(fields: Value) -> Value {
    let mut task =
        json!({ "uuid": "t", "name": "Nightly", "command": "run", "frequency": "daily" });
    task.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    task
}

fn app_with_task(fields: Value) -> FoundService {
    app_with(json!({
        "git_repository": "a/b", "server_timezone": "Asia/Kolkata", "tasks": [task(fields)],
    }))
}

#[test]
fn scheduled_tasks_keep_their_times_and_limit() {
    for (theirs, ours) in [
        ("every_minute", "* * * * *"),
        ("hourly", "0 * * * *"),
        ("@weekly", "0 0 * * 0"),
        ("yearly", "0 0 1 1 *"),
        ("*/5 1-3 * * 1", "*/5 1-3 * * 1"),
    ] {
        let found = app_with_task(json!({ "frequency": theirs }));
        assert_eq!(found.crons[0].schedule, ours);
        assert_eq!(found.crons[0].time_zone, "Asia/Kolkata");
    }
    // Seconds there, whole minutes here.
    for (seconds, minutes) in
        [(json!(300), 5), (json!(301), 6), (json!(1), 1), (json!(36_000), 600), (Value::Null, 5)]
    {
        let found = app_with_task(json!({ "timeout": seconds }));
        assert_eq!(found.crons[0].limit_minutes, minutes, "{seconds}");
    }
    let found = app_with_task(json!({ "container": "abc-123", "enabled": true }));
    assert_eq!((found.crons[0].part.as_deref(), found.notes.len()), (None, 1), "{:?}", found.notes);
}

#[test]
fn a_task_that_does_not_fit_is_listed_with_the_reason() {
    for (fields, reason) in [
        (json!({ "use_shell": false }), "without a shell"),
        (json!({ "command": null }), "does not show its command"),
    ] {
        let found = app_with_task(fields);
        assert!(found.crons.is_empty() && noted(&found, "Nightly"), "{:?}", found.notes);
        assert!(noted(&found, reason), "{:?}", found.notes);
    }
    let found = app_with_task(json!({ "enabled": false }));
    assert!(found.crons.len() == 1 && noted(&found, "Was switched off in Coolify too: Nightly"));

    let found = app_with(json!({ "git_repository": "a/b", "tasks": [task(json!({}))] }));
    assert_eq!(found.crons[0].time_zone, "UTC");
    assert!(noted(&found, "time zone"), "{:?}", found.notes);
}

#[test]
fn a_task_of_a_stack_finds_its_part() {
    let two = json!([{ "name": "web" }, { "name": "web-worker" }]);
    for (parts, databases, container, expected) in [
        (&two, json!([]), json!("web"), Some("web")),
        (&two, json!([]), json!("web-worker-abc"), Some("web-worker")),
        (&two, json!([]), json!("web-abc-120000"), Some("web")),
        (&two, json!([{ "name": "db" }]), json!("db"), Some("db")),
        // Coolify itself does not run these.
        (&two, json!([]), Value::Null, None),
        (&two, json!([]), json!("gone"), None),
        // With only one, it does not look at the name.
        (&json!([{ "name": "web" }]), json!([]), Value::Null, Some("web")),
        (&json!([{ "name": "web" }]), json!([]), json!("gone"), Some("web")),
    ] {
        let found = service_with(json!({
            "applications": parts, "databases": databases, "server_timezone": "UTC",
            "docker_compose_raw": "services: {}", "tasks": [task(json!({ "container": container }))],
        }));
        let part = found.crons.first().map(|cron| cron.part.as_deref().unwrap());
        assert_eq!(part, expected, "{container}");
        assert_eq!(
            noted(&found, "which part of the project"),
            expected.is_none(),
            "{:?}",
            found.notes
        );
    }

    // An app from a Compose file has its parts only in the file.
    let file = "services:\n  web:\n    image: x\n  db:\n    image: y\n";
    for (container, expected) in [("db-abc-120000", Some("db")), ("gone", None)] {
        let found = app_with(json!({
            "git_repository": "a/b", "build_pack": "dockercompose", "docker_compose_raw": file,
            "tasks": [task(json!({ "container": container }))],
        }));
        let part = found.crons.first().map(|cron| cron.part.as_deref().unwrap());
        assert_eq!(part, expected, "{container}");
    }
}
