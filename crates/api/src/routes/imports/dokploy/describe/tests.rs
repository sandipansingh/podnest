use super::*;

fn export(value: Value) -> Export {
    serde_json::from_value(value).unwrap()
}

/// One service, in a project with nothing else.
fn one(mut fields: Value) -> FoundService {
    let kind = fields["kind"].as_str().unwrap_or("application").to_owned();
    fields["kind"] = kind.into();
    let mut found = describe(&export(json!({ "services": [fields] }))).unwrap();
    found.projects.remove(0).environments.remove(0).services.remove(0)
}

fn app_of(service: &FoundService) -> (Option<&SourceSpec>, &BTreeMap<String, Value>) {
    match &service.what {
        What::App { source, settings, .. } => (source.as_ref(), settings),
        other => panic!("{other:?}"),
    }
}

fn noted(service: &FoundService, text: &str) -> bool {
    service.notes.iter().any(|note| note.contains(text))
}

#[test]
fn the_sample_has_everything() {
    let sample = serde_json::from_str(include_str!("../sample.json")).unwrap();
    let found = describe(&sample).unwrap();
    let project = &found.projects[0];
    assert_eq!(project.name, "Corner Shop");
    let [staging, production] = &project.environments[..] else { panic!() };
    assert!(production.production && !staging.production);
    assert_eq!((staging.services.len(), production.services.len()), (1, 6));

    let web = &production.services[0];
    let (source, settings) = app_of(web);
    let source = source.unwrap();
    assert_eq!(source.kind, SourceKind::Github);
    assert_eq!(source.repo.as_deref(), Some("corner-shop/web"));
    assert_eq!(source.root_dir, "apps/web");
    assert_eq!(source.watch_paths, ["apps/web/**"]);
    let expected = json!({
        "build": { "method": "nixpacks" }, "port": 3000, "memory_mb": 1024, "cpu_milli": 1500,
        "copies": 2,
    });
    assert_eq!(json!(settings), expected);
    let value = |name: &str| {
        web.env.iter().find(|var| var.name == name).map(|var| var.value.expose().to_owned())
    };
    assert_eq!(value("CONTACT").as_deref(), Some("help@shop.example.com"));
    assert_eq!(value("BASE_URL").as_deref(), Some("https://shop.example.com"));
    assert_eq!(value("MOTTO").as_deref(), Some("Fresh\nevery day"));
    assert_eq!(value("BROKEN"), None);
    for note in ["BROKEN", "Previews", "traefik.me"] {
        assert!(noted(web, note), "{note}: {:?}", web.notes);
    }
    assert_eq!(web.domains.len(), 1);

    let admin = &production.services[1];
    let (source, settings) = app_of(admin);
    let source = source.unwrap();
    let address = "https://git.example.com/corner-shop/admin.git";
    assert_eq!(source.repo.as_deref(), Some(address));
    // The build sees the folder of the Dockerfile, as it did there.
    assert_eq!(source.root_dir, "docker");
    assert_eq!(settings["build"], json!({ "method": "dockerfile", "path": "Dockerfile.prod" }));
    assert_eq!(settings["start_command"], "node server.js --name 'Corner Shop'");
    assert!(admin.protected);
    let names: Vec<_> = admin.env.iter().map(|var| var.name.as_str()).collect();
    assert_eq!(names, ["WEB_URL", "NPM_TOKEN", "THEME"]);

    let What::Database { engine, version, limits, .. } = &production.services[3].what else {
        panic!()
    };
    assert_eq!((engine.as_str(), version.as_deref()), ("postgres", Some("17-alpine")));
    assert_eq!((limits.memory_mb, &limits.image), (512, &None));
    assert!(matches!(&production.services[5].what, What::Compose { source: None, .. }));
}

#[test]
fn no_note_holds_a_secret() {
    let sample = serde_json::from_str(include_str!("../sample.json")).unwrap();
    let found = describe(&sample).unwrap();
    let project = &found.projects[0];
    let services = project.environments.iter().flat_map(|environment| &environment.services);
    let notes: Vec<_> = services.flat_map(|service| &service.notes).collect();
    let all = format!("{notes:?}{:?}{:?}", project.notes, found.notes);
    assert!(!all.contains("invented"), "{all}");
}

#[test]
fn code_from_other_places() {
    let gitlab = one(json!({
        "sourceType": "gitlab", "gitlabPathNamespace": "group/sub/shop", "gitlabBranch": "main",
        "gitlabBuildPath": "/", "buildPath": "/wrong",
    }));
    let source = app_of(&gitlab).0.unwrap();
    assert_eq!(source.repo.as_deref(), Some("https://gitlab.com/group/sub/shop.git"));
    assert_eq!((source.branch.as_deref(), source.root_dir.as_str()), (Some("main"), ""));
    assert!(noted(&gitlab, "gitlab.com"));

    let bitbucket = one(json!({
        "sourceType": "bitbucket", "bitbucketOwner": "o", "bitbucketRepository": "My Shop",
        "bitbucketRepositorySlug": "my-shop",
    }));
    let address = "https://bitbucket.org/o/my-shop.git";
    assert_eq!(app_of(&bitbucket).0.unwrap().repo.as_deref(), Some(address));

    for kind in ["gitea", "azure-devops", "github", "git", "docker", "new-one"] {
        let unknown = one(json!({ "sourceType": kind }));
        assert!(app_of(&unknown).0.is_none(), "{kind}");
        assert!(noted(&unknown, "Choose its source"), "{kind}");
    }

    let tagged = one(json!({
        "sourceType": "git", "customGitUrl": "git@example.com:o/shop.git",
        "triggerType": "tag", "triggerTags": ["v*", "x*"],
    }));
    let source = app_of(&tagged).0.unwrap();
    assert_eq!(source.repo.as_deref(), Some("git@example.com:o/shop.git"));
    assert_eq!(source.tag_pattern.as_deref(), Some("v*"));
    assert!(noted(&tagged, "Several tag patterns"));
}

#[test]
fn a_stage_and_the_number_of_copies_come_over() {
    let git = json!({ "sourceType": "git", "customGitUrl": "https://git.example.com/o/shop.git" });
    let with = |fields: Value| {
        let mut all = git.clone();
        all.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        one(all)
    };
    let service = with(json!({
        "buildType": "dockerfile", "dockerBuildStage": "web", "replicas": 3,
    }));
    let build = json!({ "method": "dockerfile", "path": "Dockerfile", "stage": "web" });
    assert_eq!(json!(app_of(&service).1), json!({ "build": build, "copies": 3 }));

    let service = with(json!({
        "buildType": "dockerfile", "dockerBuildStage": "$hunter2", "replicas": 3,
        "ports": [{ "publishedPort": 8080, "targetPort": 80 }],
    }));
    let build = json!({ "method": "dockerfile", "path": "Dockerfile" });
    assert_eq!(json!(app_of(&service).1), json!({ "build": build }));
    assert!(noted(&service, "stage") && noted(&service, "3 copies"), "{:?}", service.notes);
    assert!(!noted(&service, "hunter2"));
}

#[test]
fn arguments_for_the_program_of_the_image_come_over() {
    let fields = json!({
        "sourceType": "docker", "dockerImage": "cloudflare/cloudflared:1",
        "args": ["tunnel", "--name", "it's a shop", "run"],
    });
    let service = one(fields);
    let settings = json!(app_of(&service).1);
    let settings = podnest_actions::areas::services::AppSettings::read(&settings).unwrap();
    assert_eq!(settings.arguments().unwrap(), ["tunnel", "--name", "it's a shop", "run"]);
    assert_eq!(settings.start_command, None);
}

#[test]
fn a_login_in_the_address_is_taken_out() {
    for (address, clean) in [
        ("https://a:b@git.example.com/x.git", "https://git.example.com/x.git"),
        ("http://t@git.example.com/x", "http://git.example.com/x"),
        // People use their email address as a name.
        ("https://me@corp.com:s3cr3t@git.example.com/x.git", "https://git.example.com/x.git"),
        ("https://me@corp.com:s3/cr3t@git.example.com/x.git", "https://git.example.com/x.git"),
        ("https://git@corp.com:s3cr3t@git.example.com/x", "https://git.example.com/x"),
        ("https://me:s3@cr/3t@git.example.com/x", "https://git.example.com/x"),
        ("https://s3@cr/3t@git.example.com/x", "https://git.example.com/x"),
        ("me@corp.com:s3cr3t@git.example.com/x.git", "git.example.com/x.git"),
        ("me@corp.com:s3/cr3t@git.example.com/x.git", "git.example.com/x.git"),
        ("git@corp.com:s3cr3t@git.example.com/x.git", "git.example.com/x.git"),
        ("ssh://me@corp.com:s3cr3t@example.com:22/x", "ssh://me@corp.com@example.com:22/x"),
        ("https://a:p@ss@git.example.com", "https://git.example.com"),
        ("ssh://git:secret@example.com:22/x", "ssh://git@example.com:22/x"),
        ("me:s3cr3t@git.example.com/o/shop.git", "git.example.com/o/shop.git"),
        ("https://me:s3/cr3t@git.example.com/o/x.git", "https://git.example.com/o/x.git"),
        ("me:s3/cr3t@git.example.com/o/x.git", "git.example.com/o/x.git"),
        ("https://git.example.com/x.git?private_token=s", "https://git.example.com/x.git"),
        ("https://me:12/s3cr3t@git.example.com/x.git", "https://git.example.com/x.git"),
        ("https://me:s3cr3t?x@git.example.com/x.git", "https://git.example.com/x.git"),
        ("https://me:s3cr3t#x@git.example.com/x.git", "https://git.example.com/x.git"),
    ] {
        assert_eq!(without_login(address), (clean.to_owned(), true), "{address}");
    }
    for address in [
        "https://git.example.com/x@y",
        "ssh://git@example.com/x",
        "git@example.com:x",
        "git@example.com:o/x@y.git",
        "ssh://git@example.com:22/x@y",
        "deploy@example.com:o/x.git",
        "https://git.example.com:8443/x",
    ] {
        assert_eq!(without_login(address), (address.to_owned(), false), "{address}");
    }
}

#[test]
fn a_dockerfile_keeps_the_folder_its_build_sees() {
    // The folder of the app, the Dockerfile, the context, then what it is here.
    for (folder, file, context, root, path) in [
        ("/", "Dockerfile", None, "", "Dockerfile"),
        ("/", "./docker/Dockerfile", None, "docker", "Dockerfile"),
        ("/web", "Dockerfile", None, "web", "Dockerfile"),
        ("/web", "docker/Dockerfile", Some("/"), "", "web/docker/Dockerfile"),
        ("/", "docker/Dockerfile", Some("."), "", "docker/Dockerfile"),
        ("/", "web/docker/Dockerfile", Some("web"), "web", "docker/Dockerfile"),
    ] {
        let found = one(json!({
            "sourceType": "github", "owner": "o", "repository": "r", "buildPath": folder,
            "buildType": "dockerfile", "dockerfile": file, "dockerContextPath": context,
        }));
        let (source, settings) = app_of(&found);
        assert_eq!(source.unwrap().root_dir, root, "{folder} {file} {context:?}");
        assert_eq!(settings["build"]["path"], path, "{folder} {file} {context:?}");
        assert!(found.notes.is_empty(), "{:?}", found.notes);
    }
    let outside = one(json!({
        "sourceType": "github", "owner": "o", "repository": "r", "buildType": "dockerfile",
        "dockerfile": "docker/Dockerfile", "dockerContextPath": "/web",
    }));
    assert!(noted(&outside, "outside"));
}

#[test]
fn limits_are_converted() {
    for (memory, cpu, expected) in [
        (json!("1073741824"), json!("500000000"), (Some(1024), Some(500))),
        (json!(268_435_457_u64), json!(1_000_000_000), (Some(257), Some(1000))),
        (Value::Null, json!(""), (None, None)),
        (json!("0"), json!("0"), (None, None)),
        (json!("512m"), json!("1"), (None, None)),
    ] {
        let row = Row(Map::from_iter([
            ("memoryLimit".to_owned(), memory.clone()),
            ("cpuLimit".to_owned(), cpu),
        ]));
        let mut notes = Vec::new();
        assert_eq!(limits(&row, 16, &mut notes), expected, "{memory}");
        assert_eq!(notes.len(), if memory == "512m" { 2 } else { 0 }, "{memory}: {notes:?}");
    }
}

#[test]
fn databases_keep_their_version_or_image() {
    for (kind, image, version, own) in [
        ("postgres", "postgres:17", Some("17"), None),
        ("mongo", "docker.io/library/mongo:8", Some("8"), None),
        ("redis", "redis", None, None),
        ("mysql", "", None, None),
        ("postgres", "pgvector/pgvector:pg17", Some("17"), Some("pgvector/pgvector:pg17")),
        ("postgres", "postgis/postgis:17-3.5", Some("17-3.5"), Some("postgis/postgis:17-3.5")),
        ("postgres", "r.example.com:5000/pg", None, Some("r.example.com:5000/pg")),
        ("postgres", "postgresql:1", Some("1"), Some("postgresql:1")),
    ] {
        let found = one(json!({ "kind": kind, "dockerImage": image, "databasePassword": "x" }));
        let What::Database { version: got, limits, .. } = &found.what else { panic!() };
        assert_eq!((got.as_deref(), limits.image.as_deref()), (version, own), "{image}");
    }
}

#[test]
fn valkey_that_is_called_redis_stays_valkey() {
    for (image, engine, version, own) in [
        ("valkey/valkey:9-alpine", "valkey", Some("9-alpine"), None),
        ("r.example.com/valkey:9", "valkey", Some("9"), Some("r.example.com/valkey:9")),
        ("redis:8", "redis", Some("8"), None),
    ] {
        let found = one(json!({ "kind": "redis", "dockerImage": image, "databasePassword": "x" }));
        let What::Database { engine: got, version: tag, limits, username, .. } = &found.what else {
            panic!()
        };
        assert_eq!((got.as_str(), username.as_deref()), (engine, Some("default")), "{image}");
        assert_eq!((tag.as_deref(), limits.image.as_deref()), (version, own), "{image}");
    }
}

#[test]
fn odd_files_do_not_stop_it() {
    assert_eq!(
        describe(&Export::default()).unwrap().projects[0].environments[0].name,
        "production"
    );
    let odd = one(json!({
        "kind": "kubernetes", "name": 5, "appName": "x", "domains": "no", "mounts": [1, {}],
    }));
    assert_eq!(odd.name, "x");
    assert!(matches!(odd.what, What::LeftOut { .. }));
    let stack = one(json!({ "kind": "compose", "composeType": "stack" }));
    assert!(matches!(stack.what, What::LeftOut { .. }));
}

#[test]
fn an_app_is_built_the_same_way_as_before() {
    for (there, here) in [
        (json!("nixpacks"), "nixpacks"),
        (Value::Null, "nixpacks"),
        (json!("railpack"), "railpack"),
        (json!("heroku_buildpacks"), "heroku"),
        (json!("paketo_buildpacks"), "paketo"),
    ] {
        let found = one(json!({ "buildType": there }));
        assert_eq!(app_of(&found).1["build"], json!({ "method": here }));
        assert!(!noted(&found, "Railpack"));
    }
    let found = one(json!({ "buildType": "newer-secret" }));
    assert_eq!(app_of(&found).1["build"], json!({ "method": "railpack" }));
    assert!(noted(&found, "Here Railpack builds it") && !noted(&found, "newer-secret"));
}

#[test]
fn another_version_of_the_heroku_builder_is_named() {
    for (version, told) in [(json!("24"), true), (json!("26"), false), (Value::Null, false)] {
        let found = one(json!({ "buildType": "heroku_buildpacks", "herokuVersion": version }));
        assert_eq!(noted(&found, "Heroku's builder"), told, "{version}");
    }
    let found = one(json!({ "buildType": "nixpacks", "herokuVersion": "24" }));
    assert!(!noted(&found, "Heroku"));
}

/// Such a rule can be a password. Without it, everyone could open the site.
#[test]
fn an_address_with_rules_of_its_own_is_left_out_and_the_gate_is_on() {
    for kind in ["application", "compose"] {
        let found = one(json!({
            "kind": kind,
            "sourceType": "raw",
            "composeFile": "services: { web: { image: x } }",
            "domains": [
                { "host": "admin.example.com", "middlewares": ["only-us@file"] },
                { "host": "old.example.com", "middlewares": ["x@file"], "enabled": false },
                { "host": "b.example.com", "stripPath": true },
            ],
        }));
        let hosts: Vec<_> = found.domains.iter().map(|domain| domain.host.as_str()).collect();
        assert_eq!(hosts, ["b.example.com"]);
        assert!(noted(&found, "admin.example.com is not"));
        assert!(noted(&found, "Special rules for its address b.example.com"));
        assert!(found.protected);
    }
    let open = json!({ "domains": [{ "host": "a.example.com", "middlewares": [] }] });
    assert!(!one(open).protected);
}

#[test]
fn podnest_has_every_kind_of_database() {
    use podnest_integrations::{Settings, databases::DatabaseEngine, open};

    for kind in ["postgres", "mysql", "mariadb", "mongo", "redis", "libsql"] {
        let found = one(json!({ "kind": kind, "databasePassword": "x" }));
        let What::Database { engine, .. } = &found.what else { panic!() };
        assert!(open::<dyn DatabaseEngine>(engine, Settings::new()).is_ok(), "{engine}");
    }
}

#[test]
fn redis_and_mongo_get_what_the_file_does_not_say() {
    let redis = one(json!({ "kind": "redis" }));
    let What::Database { username, .. } = &redis.what else { panic!() };
    // The one in every address that Dokploy shows for it.
    assert_eq!(username.as_deref(), Some("default"));
    assert!(noted(&one(json!({ "kind": "mongo" })), "backups"));
}

/// Both would otherwise fill the memory of the server, or keep it busy for minutes.
#[test]
fn a_small_file_cannot_ask_for_a_huge_import() {
    let refused = |file: Value| match describe(&export(file)).unwrap_err() {
        Error::Invalid { message, .. } => message,
        other => panic!("{other}"),
    };
    let start = std::time::Instant::now();
    let long = format!("X={}", "x".repeat(500_000));
    let many = "${{project.X}}".repeat(2_000);
    let own = format!("{long}\nA={}", "${{X}}".repeat(2_000));
    for (project, env) in [(long.as_str(), format!("A={many}")), ("", own)] {
        let services = [json!({ "kind": "application", "env": env })];
        let message = refused(json!({ "project": { "env": project }, "services": services }));
        assert!(message.contains("too much"), "{message}");
    }
    // Also spread over many services.
    let one = json!({ "kind": "application", "env": "A=${{project.X}}" });
    refused(json!({ "project": { "env": long }, "services": vec![one; 100] }));

    let lines: String = (0..20_000).map(|number| format!("A{number}=1\n")).collect();
    let services = vec![json!({ "environmentId": "e" }); 150];
    let environments = [json!({ "environmentId": "e", "env": lines })];
    describe(&export(json!({ "environments": environments, "services": services }))).unwrap();
    let services = [json!({ "kind": "application", "env": lines })];
    refused(json!({ "services": services }));
    refused(json!({ "services": vec![json!({}); 1_000] }));
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}

#[test]
fn a_stack_comes_with_its_files_and_pages() {
    let text = "services:\n  web:\n    image: x\n    volumes:\n      - ../files/a.conf:/a\n      \
                - \"../files:/all\"\n      - ../../files/b:/b\n      - ../filesystem:/c\n";
    let found = one(json!({
        "kind": "compose", "sourceType": "raw", "composeFile": text, "autoDeploy": false,
        "domains": [
            { "host": "a.example.com", "serviceName": "web", "port": 3000 },
            { "host": "x.traefik.me", "serviceName": "web", "port": 81 },
            { "host": "off.example.com", "serviceName": "web", "port": 82, "enabled": false },
        ],
        "mounts": [
            { "type": "file", "filePath": "/conf/a.conf", "mountPath": "/a", "content": "s3cr3t" },
            { "type": "file", "filePath": "../up", "mountPath": "/up", "content": "s3cr3t" },
            { "type": "volume", "volumeName": "data", "mountPath": "/data" },
        ],
    }));
    let What::Compose { stack, source: None, .. } = &found.what else { panic!() };
    let expected = text.replace("- ../files/a", "- ./files/a").replace("\"../files:", "\"./files:");
    assert_eq!(stack.compose.expose(), expected);
    assert_eq!(stack.web, [Web::new("web", 3000), Web::new("web", 81)]);
    assert_eq!(stack.files.keys().collect::<Vec<_>>(), ["files/conf/a.conf"]);
    let left: Vec<_> = found.mounts.iter().map(|mount| mount.path.as_str()).collect();
    assert_eq!(left, ["/data", "/up"]);
}

#[test]
fn a_stack_from_git_needs_a_place() {
    let found = one(json!({
        "kind": "compose", "sourceType": "github", "owner": "o", "repository": "r",
        "branch": "main", "composePath": "./deploy/compose.yml", "autoDeploy": false,
        "mounts": [{ "type": "file", "filePath": "a", "mountPath": "/a", "content": "x" }],
    }));
    let What::Compose { stack, source: Some(source), auto_deploy: false } = &found.what else {
        panic!()
    };
    assert_eq!((source.repo.as_deref(), source.root_dir.as_str()), (Some("o/r"), ""));
    assert_eq!(stack.path.as_deref(), Some("deploy/compose.yml"));
    assert!(stack.files.is_empty() && found.mounts.len() == 1);

    let lost = one(json!({ "kind": "compose", "sourceType": "gitea" }));
    assert!(matches!(lost.what, What::LeftOut { .. }));
}
