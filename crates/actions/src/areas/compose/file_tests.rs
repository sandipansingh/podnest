use std::{collections::BTreeMap, path::Path};

use super::*;

fn read_with(text: &str, env: &[(&str, &str)]) -> Result<Project> {
    let env: BTreeMap<_, _> = env.iter().copied().collect();
    Project::read(text, &|name| env.get(name).map(|value| value.to_string()))
}

fn read(text: &str) -> Project {
    read_with(text, &[]).unwrap()
}

/// The reason why one service with these lines is refused.
fn refused(lines: &str) -> String {
    let lines = lines.replace('\n', "\n    ");
    let text = format!("services:\n  app:\n    image: app:1\n    {lines}\n");
    match read_with(&text, &[]).and_then(|project| project.check_inside(0)) {
        Err(error) => error.public_message(),
        Ok(_) => panic!("it was accepted: {lines}"),
    }
}

#[test]
fn a_usual_file_is_understood() {
    let project = read_with(
        r#"
x-env: &env
  TZ: ${TZ:-UTC}
services:
  web:
    build: { context: ./web, args: { VERSION: 2 } }
    container_name: shop
    command: server --port "80 80" 'a b'
    environment:
      <<: *env
      DATABASE_URL: postgres://shop:${PASSWORD}@db/shop
      DEBUG: false
      PRICE: $$5
    ports: ["8080:3000", 127.0.0.1:9000:9000/tcp]
    volumes:
      - uploads:/app/uploads
      - ./nginx.conf:/etc/nginx.conf:ro
      - type: tmpfs
        target: /cache
      - /app/node_modules
    depends_on:
      db: { condition: service_healthy }
      migrate: { condition: service_completed_successfully }
    deploy: { resources: { limits: { memory: 256M, cpus: "0.5" } } }
  migrate:
    image: shop:1
    entrypoint: ["/migrate", "$$HOME"]
    environment: [PASSWORD, "A=b=c", MISSING]
  db:
    image: postgres:17
    restart: always
    expose: ["5432"]
    shm_size: 128mb
    healthcheck: { test: pg_isready, interval: 1m30s, retries: 5 }
    volumes: [{ type: volume, source: data, target: /var/lib/postgresql/data, read_only: true }]
volumes: { data: {}, uploads: }
"#,
        &[("PASSWORD", "s3cret")],
    )
    .unwrap();

    let web = &project.services["web"];
    let build = web.build.as_ref().unwrap();
    assert_eq!((&*build.context, build.args["VERSION"].as_str()), ("web", "2"));
    assert_eq!(web.command.as_ref().unwrap(), &["server", "--port", "80 80", "a b"]);
    let env = |service: &Service| -> Vec<(String, String)> {
        service.env.iter().map(|(name, value)| (name.clone(), value.expose().into())).collect()
    };
    let pair = |(name, value): (&str, &str)| (name.to_owned(), value.to_owned());
    assert_eq!(
        env(web),
        [
            ("DATABASE_URL", "postgres://shop:s3cret@db/shop"),
            ("DEBUG", "false"),
            ("PRICE", "$5"),
            ("TZ", "UTC")
        ]
        .map(pair)
    );
    let port =
        |container, server, open_to| PublishedPort { container, server, udp: false, open_to };
    assert_eq!(
        web.ports,
        [port(3000, Some(8080), OpenTo::Everyone), port(9000, Some(9000), OpenTo::Server)]
    );
    let mount =
        |from, target: &str, read_only| ServiceMount { from, target: target.into(), read_only };
    let anonymous = From::Volume("web-app-node_modules".into());
    assert_eq!(
        web.mounts,
        [
            mount(From::Volume("uploads".into()), "/app/uploads", false),
            mount(From::Project("nginx.conf".into()), "/etc/nginx.conf", true),
            mount(anonymous, "/app/node_modules", false),
        ]
    );
    assert_eq!(web.tmpfs["/cache"], "");
    assert_eq!((web.memory_mb, web.cpu_milli), (Some(256), Some(500)));
    assert_eq!(web.names, ["shop"]);
    assert!(web.restart == Restart::Always);

    let migrate = &project.services["migrate"];
    assert!(migrate.restart == Restart::Never, "somebody waits for its end");
    assert_eq!(migrate.entrypoint.as_ref().unwrap(), &["/migrate", "$HOME"]);
    assert_eq!(env(migrate), [("A", "b=c"), ("PASSWORD", "s3cret")].map(pair));

    let db = &project.services["db"];
    let health = db.health.as_ref().unwrap();
    assert_eq!(health.test, ["CMD-SHELL", "pg_isready"]);
    assert_eq!((health.interval_ms, health.retries), (90_000, 5));
    assert_eq!(db.shm_bytes, Some(128 * 1024 * 1024));
    assert!(db.mounts[0].read_only);

    assert_eq!(project.order(), ["db", "migrate", "web"]);
    assert_eq!(project.guess_web(), Some(Web::new("web", 3000)));
}

#[test]
fn variables_are_filled_like_docker_compose_does() {
    let env = [("A", "a"), ("EMPTY", "")];
    let fill = |text: &str| {
        let env: BTreeMap<_, _> = env.into_iter().collect();
        fill(text, &|name| env.get(name).map(|value| value.to_string()))
    };
    for (text, wanted) in [
        ("$A-${A}", "a-a"),
        ("${NO}", ""),
        ("${NO:-x}${EMPTY:-y}${EMPTY-z}", "xy"),
        ("${NO-${A}b}", "ab"),
        ("${NO:-${ALSO:-deep}}", "deep"),
        ("${A:+yes}${NO:+no}${EMPTY+set}", "yesset"),
        ("$$A $${A} 5$ $5", "$A ${A} 5$ $5"),
        ("${A:?needed}", "a"),
        ("ü${A}🎉", "üa🎉"),
    ] {
        assert_eq!(fill(text).unwrap(), wanted, "{text}");
    }
    assert!(fill("${NO:?set it}").unwrap_err().public_message().contains("set it"));
    assert!(fill("${NO?}").unwrap_err().public_message().contains("NO"));
    assert_eq!(fill("${A").unwrap_err().code(), "invalid");
    // The value itself is never read as a pattern.
    assert_eq!(
        crate::areas::compose::fill::fill("$A", &|_| Some("$B ${C}".into())).unwrap(),
        "$B ${C}"
    );
}

#[test]
fn variables_without_a_value_are_known() {
    let text = r#"
services:
  web:
    image: "wordpress:${TAG:-6}"
    environment:
      PASSWORD: ${DB_PASSWORD}
      NAME: ${NAME-shop}
      EMPTY: ${EMPTY}
      EXTRA: ${EXTRA:+yes}
      PRICE: $$COST
      ADDRESS: mysql://$USER_NAME:${DB_PASSWORD}@db
    x-note: ${NOTE}
    # Podnest leaves labels out.
    labels: ["traefik.http.routers.web.rule=Host(`${DOMAIN}`)"]
  tool:
    image: ${TOOL}
    profiles: [tools]
configs:
  site: { content: "${TITLE}" }
"#;
    let missing = |env: &[(&str, &str)]| {
        let missing = read_with(text, env).unwrap().missing;
        missing.into_iter().collect::<Vec<_>>().join(" ")
    };
    assert_eq!(missing(&[("EMPTY", "")]), "DB_PASSWORD TITLE USER_NAME");
    let all = [("EMPTY", ""), ("DB_PASSWORD", "a"), ("USER_NAME", "b"), ("TITLE", "c")];
    assert_eq!(missing(&all), "");
}

/// Looking for missing values must not get around the limit on what is filled in.
#[test]
fn a_long_value_that_is_used_often_is_not_copied_each_time() {
    let long = "x".repeat(900 * 1024);
    let text = format!("services: {{ a: {{ image: x, command: [{}] }} }}", "$A,".repeat(40_000));
    let asked = Cell::new(0);
    let env = |_: &str| {
        asked.set(asked.get() + 1);
        Some(long.clone())
    };
    let error = Project::read(&text, &env).unwrap_err();
    assert!(error.public_message().contains("too large"), "{error}");
    assert!(asked.get() < 10, "{}", asked.get());

    let asked = Cell::new(0);
    let env = |_: &str| {
        asked.set(asked.get() + 1);
        Some("x".to_owned())
    };
    let text = "services: { a: { image: x, command: [$A, $A, $A, $A] } }";
    assert!(Project::read(text, &env).unwrap().missing.is_empty());
    assert_eq!(asked.get(), 5, "4 to fill in, and 1 to see whether there is a value");
}

#[test]
fn control_over_the_server_is_refused() {
    for (lines, word) in [
        ("privileged: true", "privileged"),
        ("network_mode: host", "network_mode"),
        ("network_mode: container:caddy", "network_mode"),
        ("pid: host", "pid"),
        ("ipc: host", "ipc"),
        ("uts: host", "uts"),
        ("userns_mode: host", "userns_mode"),
        ("cgroup: host", "cgroup"),
        ("cgroup_parent: /", "cgroup_parent"),
        ("devices: [/dev/sda]", "devices"),
        ("device_cgroup_rules: ['a *:* rwm']", "device_cgroup_rules"),
        ("cap_add: [SYS_ADMIN]", "SYS_ADMIN"),
        ("cap_add: [ALL]", "ALL"),
        ("cap_add: [cap_net_raw]", "NET_RAW"),
        ("security_opt: [seccomp=unconfined]", "security_opt"),
        ("security_opt: ['no-new-privileges:false']", "security_opt"),
        ("sysctls: { kernel.core_pattern: x }", "kernel.core_pattern"),
        ("runtime: nvidia", "runtime"),
        ("volumes_from: [other]", "volumes_from"),
        ("external_links: [podnest-web]", "external_links"),
        ("extends: { service: x }", "extends"),
        ("something_new: 1", "something_new"),
        ("volumes: ['../secret:/x']", "outside"),
        ("volumes: ['./a/../../secret:/x']", "outside"),
        ("volumes: ['~/x:/x']", "~"),
        ("volumes: ['/var/run/docker.sock:/x:ro']", "Docker socket"),
        ("env_file: ../../etc/shadow", "outside"),
        ("build: https://example.com/x.git", "build"),
        ("build: { context: ., network: host }", "network"),
        ("build: { context: ., entitlements: [security.insecure] }", "entitlements"),
        ("container_name: shop.podnest-env_1", "dot"),
        ("networks: { default: { aliases: [web.podnest-env_1] } }", "dot"),
        ("links: ['app:a.b']", "dot"),
        ("post_start: [{ command: x, privileged: true }]", "post_start"),
    ] {
        let reason = refused(lines);
        assert!(reason.contains(word), "{lines}: {reason}");
        assert!(reason.contains("app"), "{lines}: which service? {reason}");
    }
    for (text, word) in [
        ("services: { a.b: { image: x } }", "dot"),
        ("services: { -a: { image: x } }", "-a"),
        ("services: {}", "no services"),
        ("services: { a: { command: x } }", "image"),
        ("include: [x.yaml]\nservices: { a: { image: x } }", "include"),
        ("a: b", "a"),
        ("- a", "Compose"),
        ("services: [", "line"),
        // A volume can be any folder of the server when its driver has options.
        (
            "services: { a: { image: x } }\nvolumes: { v: { driver_opts: { type: none, o: bind, device: / } } }",
            "driver_opts",
        ),
        ("services: { a: { image: x } }\nvolumes: { v: { external: true } }", "external"),
        ("services: { a: { image: x, volumes: ['v:/x'] } }", "volume v"),
        ("services: { a: { image: x, depends_on: [b] } }", "b"),
        (
            "services: { a: { image: x, depends_on: [b] }, b: { image: x, depends_on: [a] } }",
            "wait",
        ),
        (
            "services: { a: { image: x, secrets: [s] } }\nsecrets: { s: { external: true } }",
            "external",
        ),
        (
            "services: { a: { image: x, configs: [s] } }\nconfigs: { s: { file: /etc/shadow } }",
            "folder",
        ),
    ] {
        let reason = read_with(text, &[]).err().map(|error| error.public_message());
        assert!(reason.as_ref().is_some_and(|reason| reason.contains(word)), "{text}: {reason:?}");
    }
}

#[test]
fn a_file_that_explodes_is_refused() {
    let mut text = "a0: &a0 [x, x, x, x, x, x, x, x, x]\n".to_owned();
    for n in 1..12 {
        let last = format!("*a{}, ", n - 1).repeat(9);
        text += &format!("a{n}: &a{n} [{last}]\n");
    }
    assert_eq!(read_with(&text, &[]).err().unwrap().code(), "invalid");
    let long = format!("services: {{ a: {{ image: x }} }}\n# {}", "x".repeat(MOST_BYTES));
    assert_eq!(read_with(&long, &[]).err().unwrap().code(), "invalid");
}

#[test]
fn a_mistake_does_not_repeat_a_secret() {
    let text = "services: { a: { image: x, ports: ['${KEY}'] } }";
    let reason = read_with(text, &[("KEY", "hunter2")]).err().unwrap().public_message();
    assert!(!reason.contains("hunter2"), "{reason}");
}

#[test]
fn folders_of_the_server_are_found() {
    let project = read(
        "services: { a: { image: x, volumes: ['/mnt/films:/films:ro', '/etc/localtime:/etc/localtime:ro', 'v:/v'] } }\nvolumes: { v: }",
    );
    assert_eq!(project.server_folders(), ["/mnt/films:ro"]);
    // Whoever may change a variable must not choose the folder.
    let text = "services: { a: { image: x, volumes: ['${DIR:-/mnt}:/x'] } }";
    assert!(read_with(text, &[]).err().unwrap().public_message().contains("written out"));
}

#[test]
fn files_come_from_secrets_and_configs() {
    let project = read_with(
        "
services:
  a:
    image: x
    secrets: [key, { source: other, target: name }]
    configs: [{ source: settings, target: /etc/app.conf }]
secrets:
  key: { environment: KEY }
  other: { file: ./other.txt }
configs:
  settings: { content: 'port=${PORT:-1}' }
",
        &[("KEY", "hunter2")],
    )
    .unwrap();
    let mounts: Vec<_> = project.services["a"].mounts.iter().map(|mount| &*mount.target).collect();
    assert_eq!(mounts, ["/etc/app.conf", "/run/secrets/key", "/run/secrets/name"]);
    let files: Vec<_> = project.files.values().map(|text| text.expose()).collect();
    assert_eq!(files, ["port=1", "hunter2"]);
}

#[test]
fn the_website_is_found_only_when_it_is_clear() {
    let guess = |text: &str| read(text).guess_web().map(|web| (web.service, web.port));
    let one =
        "services: { a: { image: x, expose: [3000] }, db: { image: x, ports: ['5432:5432'] } }";
    assert_eq!(guess(one), Some(("a".into(), 3000)));
    let two = "services: { a: { image: x, ports: ['3000'] }, b: { image: x, ports: ['4000'] } }";
    assert_eq!(guess(two), None);
    // A port that is opened counts more than one that is only mentioned.
    let both = "services: { a: { image: x, expose: [3000] }, b: { image: x, ports: ['80:4000'] } }";
    assert_eq!(guess(both), Some(("b".into(), 4000)));
}

#[test]
fn a_port_keeps_the_address_in_front_of_it() {
    let read = |port: &str| {
        let text = format!("services: {{ a: {{ image: x, ports: [{port}] }} }}");
        Project::read(&text, &|name| (name == "AT").then(|| "127.0.0.1".to_owned())).unwrap()
    };
    let long = |address: &str| format!("{{ target: 80, published: 8080, host_ip: '{address}' }}");
    let of = |port: &str| {
        let ports = read(port).services["a"].ports.clone();
        assert_eq!((ports[0].container, ports[0].server), (80, Some(8080)), "{port}");
        ports[0].open_to
    };
    for port in ["'8080:80'", "'0.0.0.0:8080:80'", "'[::]:8080:80'", "':::8080:80'"] {
        assert_eq!(of(port), OpenTo::Everyone, "{port}");
    }
    assert_eq!(of("{ target: 80, published: 8080 }"), OpenTo::Everyone);
    for address in ["0.0.0.0", "::"] {
        assert_eq!(of(&long(address)), OpenTo::Everyone, "{address}");
    }
    let local = ["127.0.0.1:8080:80", "127.0.0.1:8080:80/tcp", "[::1]:8080:80", "::1:8080:80"];
    for port in local.into_iter().chain(["${AT}:8080:80"]) {
        assert_eq!(of(&format!("'{port}'")), OpenTo::Server, "{port}");
    }
    for address in ["127.0.0.1", "::1", "[::1]", "${AT}"] {
        assert_eq!(of(&long(address)), OpenTo::Server, "{address}");
    }
    for address in ["192.0.2.7", "127.0.0.2", "[2001:db8::7]", "localhost", "127.1", "${NO:-}"] {
        assert_eq!(of(&format!("'{address}:8080:80'")), OpenTo::Other, "{address}");
        assert_eq!(of(&long(address)), OpenTo::Other, "{address}");
    }
    assert_eq!(read("'127.0.0.1:8000-8002:80-82'").services["a"].ports[2].open_to, OpenTo::Server);

    // The address may come from a secret, so it is not repeated.
    let error = read("'192.0.2.7:8080:80'").check_ports().unwrap_err().public_message();
    assert!(error.contains("port 80") && error.contains("127.0.0.1"), "{error}");
    assert!(!error.contains("192.0.2.7"), "{error}");
    assert!(read("'192.0.2.7:8080:80/udp'").check_ports().is_err());
    // None of these is opened, so nothing is wrong.
    for port in ["'192.0.2.7:443:80/udp'", "'192.0.2.7::80'", "'8080:80'", "'[::1]:8080:80'"] {
        read(port).check_ports().unwrap();
    }
}

/// The file alone is fine, because its ports stay closed.
#[test]
fn an_address_in_front_of_a_port_counts_once_ports_are_opened() {
    let mut stack =
        super::super::Stack::new("services: { web: { image: x, ports: ['192.0.2.7:8080:80'] } }");
    stack.check().unwrap();
    stack.open_ports = true;
    assert_eq!(stack.check().map(drop).unwrap_err().code(), "invalid");
}

/// Every converted template is understood, or refused for a reason that is written here.
#[test]
fn the_catalog_is_understood() {
    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/catalog");
    let known = [
        "security_opt",
        "driver_opts",
        "volumes_from",
        "more than 100 ports",
        "has a dot",
        // Only here: the variable holds a folder that the person chooses.
        "uses the volume 1,",
    ];
    let (mut wrong, mut fine, mut count) = (Vec::new(), 0, 0);
    for folder in std::fs::read_dir(catalog).unwrap().flatten() {
        let text = |name: &str| std::fs::read_to_string(folder.path().join(name)).unwrap();
        let template: serde_json::Value = serde_json::from_str(&text("template.json")).unwrap();
        let power = template["needs"].as_array().unwrap().iter().any(|need| need != "ports");
        count += 1;
        match Project::read(&text("compose.yaml"), &|_| Some("1".into())) {
            Ok(_) => fine += 1,
            Err(error) => {
                let reason = error.public_message();
                if !power && !known.iter().any(|known| reason.contains(known)) {
                    wrong.push(format!("{}: {reason}", folder.file_name().display()));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(fine * 100 > count * 90, "only {fine} of {count}");
}

#[test]
fn deep_variables_do_not_end_the_program() {
    let deep = |levels: usize| {
        let value = format!("{}x{}", "${A:-".repeat(levels), "}".repeat(levels));
        read_with(&format!("services: {{ a: {{ image: x, hostname: '{value}' }} }}"), &[])
    };
    assert_eq!(deep(10).unwrap().services["a"].hostname.as_deref(), Some("x"));
    for levels in [100, 20_000] {
        assert_eq!(deep(levels).err().unwrap().code(), "invalid");
    }
}

#[test]
fn limits_give_no_power_over_the_server() {
    assert!(refused("ulimits: { rtprio: 99 }").contains("rtprio"));
    assert!(refused("ulimits: { nice: 40 }").contains("nice"));
    // More than this overflows on the way to Docker, where 0 is no limit at all.
    for lines in [
        "mem_limit: 17592186044416m",
        "mem_limit: 99999999999t",
        "shm_size: 99999999999t",
        "deploy: { resources: { limits: { memory: 99999999999t } } }",
    ] {
        assert!(refused(lines).contains("cannot be used"), "{lines}");
    }
    let project = read("services: { a: { image: x, ulimits: { nofile: 65536, memlock: -1 } } }");
    assert_eq!(project.services["a"].ulimits.len(), 2);
}

#[test]
fn a_build_has_a_stage_and_secrets_by_name() {
    let file = r#"
services:
  web:
    build:
      context: .
      target: ${STAGE}
      secrets: [ token, { source: note, target: other } ]
secrets:
  token: { environment: TOKEN }
  note: { file: ./note.txt }
  away: { external: true }
"#;
    let of = |text: &str| read_with(text, &[("TOKEN", "abc"), ("STAGE", "web-1.2")]);
    let mut project = of(file).unwrap();
    let build = project.services.remove("web").unwrap().build.unwrap();
    assert_eq!(build.target.as_deref(), Some("web-1.2"));
    assert!(matches!(&build.secrets["token"], BuildSecret::Text(text) if text.expose() == "abc"));
    assert!(matches!(&build.secrets["other"], BuildSecret::Path(path) if path == "note.txt"));
    for (from, to, why) in [
        ("${STAGE}", "--opt", "target"),
        ("target: other", "target: \"a,src=/etc/x\"", "secrets"),
        ("[ token,", "[ away,", "external"),
        ("[ token,", "[ nobody,", "nobody"),
    ] {
        let error = of(&file.replace(from, to)).unwrap_err().public_message();
        assert!(error.contains(why), "{error}");
    }
}

#[test]
fn a_build_cannot_change_how_it_is_built() {
    for lines in [
        "build: { context: ., args: { BUILDKIT_CACHE_MOUNT_NS: podnest-app/svc_1 } }",
        "build: { context: ., args: ['BUILDKIT_SYNTAX=evil/frontend'] }",
        "build: { context: ., args: { '${NAME:-BUILDKIT_X}': '1', buildkit_y: '1' } }",
    ] {
        assert!(refused(lines).to_uppercase().contains("BUILDKIT_"), "{lines}");
    }
}

#[test]
fn only_the_named_folders_of_the_server_are_allowed() {
    let project =
        |volumes: &str| read(&format!("services: {{ a: {{ image: x, volumes: [{volumes}] }} }}"));
    let missing = |volumes: &str, allowed: &[&str]| {
        let allowed: Vec<_> = allowed.iter().map(|folder| folder.to_string()).collect();
        project(volumes).folders_not_in(&allowed)
    };
    let films = "'/mnt/films:/x'";
    assert_eq!(missing(films, &[]), ["/mnt/films"]);
    assert!(missing(films, &["/mnt/films"]).is_empty());
    assert!(missing("'/mnt//films/./:/x'", &["/mnt/films/"]).is_empty());
    // To read is less than to write, and a folder inside or around it is another one.
    assert_eq!(missing(films, &["/mnt/films:ro"]), ["/mnt/films"]);
    assert!(missing("'/mnt/films:/x:ro'", &["/mnt/films:ro"]).is_empty());
    assert!(missing("'/mnt/films:/x:ro'", &["/mnt/films"]).is_empty());
    assert_eq!(missing("'/mnt/films:/x:ro'", &["/mnt"]), ["/mnt/films:ro"]);
    assert_eq!(missing("'/mnt:/x', '/srv:/y'", &["/mnt/films", "/srv"]), ["/mnt"]);
}

#[test]
fn copies_count_only_on_a_swarm() {
    let text = "
services:
  web: { image: a, deploy: { replicas: 3 }, mem_limit: 100m, cpus: 0.5 }
  job: { image: a, deploy: { replicas: 3 }, mem_limit: 100m, cpus: 0.5, restart: 'no' }
  db: { image: a, deploy: { replicas: 3 }, mem_limit: 100m, cpus: 0.5, volumes: ['data:/x'] }
  conf: { image: a, deploy: { replicas: 2 }, mem_limit: 100m, cpus: 0.5, volumes: ['./x:/x:ro'] }
volumes: { data: {} }
";
    let project = Project::read(text, &|_| None).unwrap();
    let copies: Vec<_> = project.services.iter().map(|(name, s)| (&**name, s.on_swarm())).collect();
    assert_eq!(copies, [("conf", 2), ("db", 1), ("job", 1), ("web", 3)]);
    assert_eq!(project.totals(1, false, &BTreeMap::new()), (400, Some(2000)));
    assert_eq!(project.totals(1, true, &BTreeMap::new()), (700, Some(3500)));

    for wrong in ["101", "-1", "many"] {
        let text = format!("services: {{ web: {{ image: a, deploy: {{ replicas: {wrong} }} }} }}");
        assert!(Project::read(&text, &|_| None).is_err(), "{wrong}");
    }
}

#[test]
fn a_small_file_cannot_become_a_huge_one() {
    let big = "x".repeat(100_000);
    let many = |text: &str| text.repeat(5000);
    for text in [
        format!("services: {{ a: {{ image: x, command: '{}' }} }}", many("${A}")),
        format!("services: {{ a: {{ image: x, command: [{}] }} }}", many("$A, ")),
        format!("services: {{ a: {{ image: x, command: '{}' }} }}", many("${NO:-$A}")),
        format!(
            "services: {{ a: {{ image: x }} }}\nconfigs: {{ a: {{ content: '{}' }} }}",
            many("$A")
        ),
    ] {
        let said = read_with(&text, &[("A", &big)]).unwrap_err().public_message();
        assert!(said.contains("too large"), "{said}");
    }
    // The same with a text of the file itself.
    let again = many("*a, ");
    let text = format!("x-a: &a '{big}'\nservices: {{ a: {{ image: x, command: [{again}] }} }}");
    let said = read_with(&text, &[]).unwrap_err().public_message();
    assert!(said.contains("cannot be read"), "{said}");
    // What people really have still works.
    let text = "services: { a: { image: x, environment: { A: $A, B: $A, C: $A } } }";
    assert_eq!(read_with(text, &[("A", &big)]).unwrap().services["a"].env.len(), 3);
}

#[test]
fn a_mistake_is_explained_without_the_values() {
    let env = [("KEY", "hunter-22-secret"), ("PAIR", "first-half:second-half")];
    for line in [
        "command: '${NO:?missing ${KEY}}'",
        "cap_add: ['${KEY}']",
        "container_name: '${KEY}.x'",
        "volumes: ['${KEY}:/data']",
        "volumes: ['${PAIR}:/data']",
        "volumes: ['${PAIR}/data']",
        "depends_on: ['${KEY}']",
        "links: ['${KEY}']",
        "env_file: ['/${KEY}']",
        "secrets: ['${KEY}']",
        "privileged: '${KEY}'",
        "security_opt: ['${KEY}']",
        "ports: ['${KEY}']",
        "restart: '${KEY}'",
        "mem_limit: '${KEY}'",
        "network_mode: '${KEY}'",
        "networks: ['${KEY}']",
        "healthcheck: { interval: '${KEY}' }",
        "ulimits: { nofile: '${KEY}' }",
        "sysctls: ['${KEY}=1']",
        "devices: ['${KEY}']",
        "build: { context: '../${KEY}' }",
    ] {
        let text = format!("services: {{ app: {{ image: x, {line} }} }}");
        let said = match read_with(&text, &env) {
            Err(error) => error.public_message().to_lowercase(),
            Ok(project) => project.notes.join(" ").to_lowercase(),
        };
        for part in ["hunter", "first-half", "second-half"] {
            assert!(!said.contains(part), "{line}: {said}");
        }
    }
    let said = read_with("services: { app: { image: x, cap_add: [NET_ADMIN] } }", &env);
    assert!(said.unwrap_err().public_message().contains("NET_ADMIN"));
}

#[test]
fn a_long_message_is_not_searched_for_values() {
    let value = "abcdefg,".repeat(12_000);
    let text = format!(
        "services: {{ a: {{ image: x, command: '$A$B$C$D' }}, b: {{ image: x, cap_add: ['{}'] }} }}",
        "Z".repeat(40_000)
    );
    let env = ["A", "B", "C", "D"].map(|name| (name, value.as_str()));
    let start = std::time::Instant::now();
    let said = read_with(&text, &env).unwrap_err().public_message();
    assert!(said.len() < 200, "{} letters", said.len());
    assert!(start.elapsed().as_millis() < 500, "{:?}", start.elapsed());
}

#[test]
fn a_service_can_use_the_image_that_another_one_builds() {
    let project = read(
        r#"
services:
  web: { build: ., image: shop }
  worker: { image: "docker.io/library/shop:latest", command: worker }
  second: { build: ./second, image: shop }
  older: { image: "shop:1" }
  other: { image: "registry.example.com/shop" }
  plain: { build: ./plain }
  away: { build: ., image: "registry.example.com:5000/a/shop", profiles: [dev] }
  prod: { image: "registry.example.com:5000/a/shop" }
"#,
    );
    assert_eq!(project.built_by("worker"), Some("second"));
    for own in ["web", "second", "older", "other", "plain", "prod", "nobody"] {
        assert_eq!(project.built_by(own), None, "{own}");
    }
}

#[test]
fn a_service_need_not_wait_for_one_that_is_left_out() {
    let file = r#"
services:
  web:
    image: a
    depends_on:
      db: { condition: service_started }
      mail: { condition: service_healthy, required: false }
      gone: { required: false }
  db: { image: a }
  mail: { image: a, profiles: [dev, test] }
"#;
    let without = read(file);
    assert_eq!(without.services["web"].after.keys().collect::<Vec<_>>(), ["db"]);
    assert!(!without.services.contains_key("mail"));
    for chosen in ["dev", "other, test", "*"] {
        let with = read_with(file, &[("COMPOSE_PROFILES", chosen)]).unwrap();
        assert_eq!(with.services["web"].after["mail"], After::Healthy, "{chosen}");
        assert!(with.notes.is_empty(), "{:?}", with.notes);
    }
    assert!(!read_with(file, &[("COMPOSE_PROFILES", "de")]).unwrap().services.contains_key("mail"));
    // One that it does need.
    let needs = file.replace(", required: false }", " }");
    assert!(read_with(&needs, &[]).unwrap_err().public_message().contains("left out"));
}

#[test]
fn a_path_can_lead_above_the_file_as_far_as_the_repository_goes() {
    let project = read(
        r#"
services:
  web:
    build: { context: .., dockerfile: deploy/Dockerfile }
    env_file: [ ../app.env, a/../own.env ]
    volumes: [ "../../conf/./x:/conf", "./own:/own" ]
  second: { build: { context: ../app, dockerfile: ../docker/Dockerfile } }
  third: { build: { context: ./app, dockerfile: ../Dockerfile.app } }
  fourth: { build: { dockerfile_inline: "FROM a" } }
"#,
    );
    let build = |name: &str| project.services[name].build.as_ref().unwrap();
    assert_eq!(shown_path(&build("web").context), "..");
    assert_eq!(build("web").dockerfile, Dockerfile::Context("deploy/Dockerfile".into()));
    let Dockerfile::Project(path) = &build("second").dockerfile else { panic!("not outside") };
    assert_eq!(shown_path(path), "../docker/Dockerfile");
    assert_eq!(build("third").dockerfile, Dockerfile::Project("Dockerfile.app".into()));
    assert_eq!(build("fourth").dockerfile, Dockerfile::Text("FROM a".into()));
    let web = &project.services["web"];
    let files: Vec<_> = web.env_files.iter().map(|file| shown_path(&file.path)).collect();
    assert_eq!(files, ["../app.env", "./own.env"]);
    assert!(
        matches!(&web.mounts[0].from, From::Project(path) if above(path) == Some((2, "conf/x")))
    );
    assert!(project.check_inside(2).is_ok());
    for levels in [0, 1] {
        let error = project.check_inside(levels).unwrap_err().public_message();
        assert!(error.contains("outside the project"), "{error}");
    }
    // Who writes the inner form by hand gets no further.
    let by_hand = read("services: { web: { image: a, volumes: ['./.podnest/above/1/x:/x'] } }");
    assert!(by_hand.check_inside(0).is_err());
}

#[test]
fn only_a_service_nobody_connects_to_may_run_once() {
    let mut project = read(
        r#"
services:
  task: { image: a }
  says: { image: a, restart: always }
  port: { image: a, ports: ["80:80"] }
  test: { image: a, healthcheck: { test: "true" } }
"#,
    );
    let names: Vec<String> = project.services.keys().cloned().collect();
    project.run_once(&names);
    let once = |name: &str| project.services[name].restart == Restart::OnFailure;
    assert!(once("task"));
    assert!(!once("says") && !once("port") && !once("test"));
}

#[test]
fn a_volume_without_a_name_is_never_a_named_one() {
    let places = |project: &Project, name: &str| {
        let mounts = project.services[name].mounts.iter();
        mounts.map(|mount| (mount.target.clone(), mount.from.clone())).collect::<Vec<_>>()
    };
    let volume = |target: &str, name: &str| (target.to_owned(), From::Volume(name.to_owned()));
    let plain = read("services: { app: { image: x, volumes: [/data, /data] } }");
    assert_eq!(places(&plain, "app"), [volume("/data", "app-data")]);
    assert!(!plain.shares_volumes());

    let mut both = read(
        "services: { app: { image: x, volumes: ['app-data:/lib', /data, /a/b, /a-b] } }\n\
         volumes: { app-data: }",
    );
    let names: BTreeSet<_> =
        places(&both, "app").into_iter().map(|(_, from)| from_name(from)).collect();
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(names.contains("app-data") && names.contains("app-a-b"), "{names:?}");
    assert_eq!(names, both.volumes);
    assert!(both.shares_volumes());
    // A version from before keeps its data where it is.
    both.share_volumes();
    assert_eq!(both.volumes, ["app-a-b", "app-data"].map(str::to_owned).into());
    assert_eq!(places(&both, "app")[1], volume("/data", "app-data"));
}

fn from_name(from: From) -> String {
    match from {
        From::Volume(name) => name,
        other => panic!("{other:?}"),
    }
}

#[test]
fn networks_that_have_no_effect_are_named() {
    let notes = |services: &str, networks: &str| {
        read(&format!("services: {{ {services} }}\nnetworks: {{ {networks} }}")).notes.join("\n")
    };
    let all = "a: { image: x, networks: [one] }, b: { image: x, networks: { one: , two: } }";
    assert_eq!(notes(all, "one: , two: { internal: false }"), "");
    assert_eq!(
        notes("a: { image: x }, b: { image: x }", "one: { internal: true }"),
        "",
        "not used"
    );
    assert!(notes(all, "one: { internal: true }").contains("reach the internet"));
    assert!(notes(all, "one: { external: true }").contains("\"external\" of the network one"));
    let fixed = "a: { image: x, networks: { one: { ipv4_address: 10.0.0.2 } } }";
    assert!(notes(fixed, "one: ").contains("ipv4_address of the service a"));
    let apart = "a: { image: x }, b: { image: x, networks: [one] }";
    assert!(notes(apart, "one: ").contains("can reach each other"));
}

#[test]
fn copies_without_a_swarm_need_a_service_that_can_have_them() {
    let file = "services:\n  web: { image: a, ports: ['80:80'], deploy: { replicas: 3 } }\n  \
                db: { image: b, volumes: ['/data'], deploy: { replicas: 2 } }\n  \
                job: { image: c, restart: 'no', deploy: { replicas: 2 } }\n  \
                many: { image: d, mem_limit: 10m, deploy: { replicas: 50 } }\n  \
                one: { image: e, deploy: { replicas: 1 } }\n";
    let mut project = Project::read(file, &|_| None).unwrap();
    let copies = |open_ports: bool| {
        project.copies(open_ports, &BTreeSet::new()).0.into_iter().collect::<Vec<_>>()
    };
    assert_eq!(copies(false), [("many".to_owned(), 10), ("web".to_owned(), 3)]);
    assert_eq!(copies(true), [("many".to_owned(), 10)]);
    let tasks = ["many".to_owned()].into();
    let (none, notes) = project.copies(true, &tasks);
    assert!(
        none.is_empty() && notes.iter().any(|note| note == "many runs once, because it is a task.")
    );
    let (copies, notes) = project.copies(true, &BTreeSet::new());
    assert!(notes.contains(&"web runs once, because it opens a port of the server.".to_owned()));
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert_eq!(project.totals(100, false, &copies).0, 4 * 100 + 10 * 10);
    project.add_copies(&copies);
    assert_eq!(project.services.len(), 14);
    assert_eq!(project.totals(100, false, &copies).0, 4 * 100 + 10 * 10, "each is counted once");
}
