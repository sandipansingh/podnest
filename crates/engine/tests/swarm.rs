//! Compose projects on a Docker Swarm of three servers. They need Docker with privileged containers
//! and take minutes, so they run only when asked:
//! `scripts/test.sh -p podnest-engine --test swarm -- --ignored --test-threads 1`

mod lab;
mod world;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use futures_util::StreamExt;
use lab::Lab;
use podnest_actions::areas::{
    compose::{ChangeCompose, CreateCompose, PartState, Stack, StartCompose, StopCompose},
    deploys::CreateDeploy,
    servers::{AddServer, CheckServer, ONLINE},
    site_rules::ChangeSiteRules,
    swarm::{OnServer, placed},
};
use podnest_db::{
    entities::{deploys, servers, services},
    kinds::DeployState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    values::Json,
};
use podnest_engine::{Engine, host::Host, monitoring::Hosts, swarm};
use serde_json::json;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use world::{World, run};

/// A website with three copies, and a program that keeps data, and takes a while to stop.
fn shop(text: &str) -> String {
    format!(
        "
services:
  web:
    image: busybox:1.37
    init: true
    expose: [80]
    command: ['sh', '-c', 'mkdir /www; echo {text} > /www/index.html; exec httpd -f -h /www']
    deploy: {{ replicas: 3 }}
    depends_on: {{ setup: {{ condition: service_completed_successfully }} }}
    healthcheck: {{ test: wget -qO /dev/null http://127.0.0.1/, interval: 1s }}
  setup:
    image: busybox:1.37
    command: ['sh', '-c', 'nc -w 5 store 7000 </dev/null | grep kept']
    depends_on: [store]
    restart: 'no'
  store:
    image: busybox:1.37
    init: true
    command:
      - sh
      - -c
      - |
        trap 'sleep 6; echo end >> /data/starts; exit' TERM
        echo start >> /data/starts; echo kept > /data/x
        nc -lk -p 7000 -e cat /data/x & wait
    deploy: {{ replicas: 3 }}
    volumes: ['data:/data', './conf.txt:/conf.txt:ro']
volumes: {{ data: {{}} }}
"
    )
}

struct Shop<'a> {
    world: &'a World,
    lab: &'a Lab,
    id: String,
    slug: String,
    servers: Vec<String>,
}

/// Uses the servers of the lab in Podnest, like a person adds them.
async fn add_servers(world: &World, lab: &Lab) -> Vec<String> {
    // The servers of most cloud machines for tests cannot encrypt a network.
    if std::env::var("PODNEST_TEST_ENCRYPTED").is_err() {
        swarm::allow_plain_for_tests();
    }
    let mut ids = Vec::new();
    for number in 1..=3 {
        let (name, address) = (format!("Server {number}"), lab.address(number));
        let add = AddServer::new(None, &name, &address, 22, "root", Some(lab.key.clone())).unwrap();
        let id = world.act(add).await.id;
        world.act(CheckServer { id: id.clone() }).await;
        ids.push(id);
    }
    lab::patiently(world).await;
    for id in &ids {
        let row = servers::Entity::find_by_id(id).one(world.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(row.status, ONLINE);
    }
    ids
}

impl<'a> Shop<'a> {
    async fn new(
        world: &'a World,
        lab: &'a Lab,
        servers: &[String],
        name: &str,
        text: &str,
    ) -> Self {
        let mut stack = Stack::new(shop(text));
        stack.files.insert("conf.txt".into(), "a setting".into());
        let mut new = CreateCompose::new(&world.environment, name, stack);
        new.server_id.clone_from(&servers[0]);
        let id = world.act(new).await.id;
        let mut change = ChangeCompose::new(&id);
        change.timeout_seconds = Some(300 * lab::slowness() as u32);
        world.act(change).await;
        let shop = Self { world, lab, id, slug: name.into(), servers: servers.to_vec() };
        shop.set_swarm(true).await;
        shop
    }

    /// Like `swarm.set`, which is switched off.
    async fn set_swarm(&self, on: bool) {
        let db = &self.world.cx.db;
        let row = services::Entity::find_by_id(&self.id).one(db.read()).await.unwrap().unwrap();
        let mut settings = row.settings.0.clone();
        settings["swarm"] = json!(on);
        let mut row = row.into_active_model();
        row.settings = Set(Json(settings));
        let tx = db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn change(&self, compose: String) {
        let mut change = ChangeCompose::new(&self.id);
        change.compose = Some(compose.into());
        self.world.act(change).await;
    }

    async fn deploy(&self) -> deploys::Model {
        let id = self.world.act(CreateDeploy::new(&self.id, None)).await.id;
        lab::patiently(self.world).await;
        self.world.deploy(&id).await
    }

    async fn works(&self) {
        let deploy = self.deploy().await;
        let log = self.world.log(&deploy.id).await.join("\n");
        assert_eq!((deploy.state, &deploy.reason), (DeployState::Ready, &None), "{log}");
        println!("{log}");
    }

    fn name(&self, name: &str) -> String {
        format!("{}-{name}", self.id)
    }

    /// How many containers of a service run on each server.
    fn spread(&self, name: &str) -> Vec<usize> {
        (1..=3).map(|number| self.lab.containers(number, &self.name(name)).len()).collect()
    }

    /// Runs in a container of this service, on the first server that has one.
    fn inside(&self, name: &str, script: &str) -> Result<String, String> {
        for number in 1..=3 {
            if let Some(id) = self.lab.containers(number, &self.name(name)).first() {
                let name = self.lab.name(number);
                return lab::try_docker(&["exec", &name, "docker", "exec", id, "sh", "-c", script]);
            }
        }
        panic!("{name} runs nowhere")
    }

    /// What a visitor gets who comes through one server.
    async fn visit(&self, number: usize) -> Result<(u16, String), reqwest::Error> {
        let host = format!("{}.apps.test", self.slug);
        let client = browser(&host, &self.lab.address(number));
        let answer = client.get(format!("https://{host}/")).send().await?;
        Ok((answer.status().as_u16(), answer.text().await?.trim().to_owned()))
    }

    async fn shows(&self, number: usize, text: &str, seconds: u64) {
        let mut last = None;
        for _ in 0..seconds * 2 * lab::slowness() {
            last = Some(self.visit(number).await);
            if matches!(&last, Some(Ok((200, seen))) if seen == text) {
                return;
            }
            sleep(Duration::from_millis(500)).await;
        }
        panic!("server {number} shows {last:?} and not {text}");
    }
}

fn browser(host: &str, address: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .resolve(host, format!("{address}:443").parse().unwrap())
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(5 * lab::slowness()))
        .build()
        .unwrap()
}

/// Part 1: nothing gets around the firewall, the image download or Caddy.
/// Part 2: deploy, update, a version that does not work, stop, start, and off the Swarm again.
#[test]
#[ignore = "needs privileged containers and minutes"]
fn a_project_runs_on_a_swarm() {
    run(async {
        let lab = Lab::start(3).await;
        let world = World::new().await;
        let ids = add_servers(&world, &lab).await;
        let shop = Shop::new(&world, &lab, &ids, "shop", "one").await;
        shop.works().await;

        // Three copies, and one of what keeps data, on the project's own server.
        assert_eq!(shop.spread("web").iter().sum::<usize>(), 3);
        assert_eq!(shop.spread("store"), [1, 0, 0]);
        assert_eq!(shop.inside("store", "cat /conf.txt").unwrap(), "a setting");
        for number in 1..=3 {
            shop.shows(number, "one", 15).await;
        }
        web_sees_all_copies(&shop).await;
        nothing_gets_around(&shop).await;
        rules_count_on_every_server(&shop).await;
        apart(&world, &lab, &shop).await;
        visitors_see_no_update(&shop).await;
        old_versions_are_not_in_the_log(&shop).await;
        a_broken_version_goes_back(&shop).await;

        // Stopped, started, and off the Swarm. The data is the same all the time.
        world.act(StopCompose { id: shop.id.clone() }).await;
        lab::patiently(&world).await;
        assert_eq!((shop.spread("web"), shop.spread("store")), (vec![0; 3], vec![0; 3]));
        world.act(StartCompose { id: shop.id.clone() }).await;
        lab::patiently(&world).await;
        shop.shows(2, "two", 60).await;
        let starts = shop.inside("store", "grep -c start /data/starts").unwrap();
        assert_eq!(starts.trim(), "2");

        // The Swarm may not use its own server any more, and is still stopping what writes there.
        lab.sh(1, "docker node update --availability drain s1");
        // Server 2 cannot change its firewall now, and must do it later.
        lab.sh(2, "mv /usr/local/bin/flock /away");
        // A container of another project that the Swarm could not end on this server.
        lab.sh(
            3,
            "docker run -d --name left --network none --label dev.podnest.managed=true \
             --label dev.podnest.service=gone --label dev.podnest.swarm=web --entrypoint sleep \
             $(docker inspect -f '{{.Image}}' podnest-caddy) 900",
        );
        shop.set_swarm(false).await;
        shop.works().await;
        assert_eq!(placed(world.cx.db.read(), &shop.id).await.unwrap(), None);
        shop.shows(1, "two", 15).await;
        for number in 1..=3 {
            let left = format!("docker service ls; docker network ls | grep {} || true", shop.id);
            assert!(!lab.sh(number, &left).contains(&shop.id));
        }
        for number in 1..=3 {
            let labels = lab.sh(number, "docker node inspect self -f '{{.Spec.Labels}}'");
            assert!(!labels.contains(&shop.id), "{labels}");
            // Other stacks on the Swarm are left alone again. Apps on a server never are.
            let rules = lab.sh(number, "iptables -t mangle -S");
            assert_eq!(rules.contains("gwbridge"), number == 3, "server {number}: {rules}");
            assert!(rules.contains("-i podnest-+ -j PODNEST-OUT"));
            let known = lab.sh(number, "ls /etc/podnest-safety/swarm.rules 2>/dev/null || true");
            assert_eq!(known.is_empty(), number != 2, "server {number}");
        }
        lab.sh(2, "mv /away /usr/local/bin/flock");
        closes(&world, &lab, 2).await;
        let kept = format!("docker exec {} cat /data/starts", shop.name("store"));
        // Two never used the data at once.
        assert_eq!(lab.sh(1, &kept), "start\nend\nstart\nend\nstart");
    });
}

struct Servers(Arc<Engine>);

#[async_trait::async_trait]
impl Hosts for Servers {
    async fn host(&self, server_id: &str) -> podnest_core::Result<Arc<dyn Host>> {
        self.0.host(server_id).await
    }
}

/// The server lets nobody in any more. After a failure, that is not tried again at once.
async fn closes(world: &World, lab: &Lab, number: usize) {
    for _ in 0..100 {
        swarm::repair(&world.engine).await.unwrap();
        if lab.sh(number, "ls /etc/podnest-safety").is_empty() {
            return;
        }
        sleep(Duration::from_secs(1)).await;
    }
    panic!("server {number} still lets the others in");
}

async fn web_sees_all_copies(shop: &Shop<'_>) {
    let hosts = Arc::new(Servers(shop.world.engine.clone()));
    let router = swarm::routes(hosts, CancellationToken::new());
    let ask = async |path: String| {
        let path = format!("/swarm/{},srv_unknown{path}", shop.servers.join(","));
        let request = Request::get(path).body(Body::empty()).unwrap();
        let answer = router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), 200);
        answer.into_body()
    };
    let body = ask(format!("/{}", shop.id)).await;
    let all: Vec<OnServer> =
        serde_json::from_slice(&to_bytes(body, 100_000).await.unwrap()).unwrap();
    assert_eq!(all[3].parts, None, "a server that does not answer");
    let count = |name: &str, state| {
        let parts = all.iter().filter_map(|server| server.parts.as_ref()).flatten();
        parts.filter(|part| part.name == name && part.state == state).count()
    };
    assert_eq!(count("web", PartState::Running), 3);
    assert_eq!(count("store", PartState::Running), 1);
    assert_eq!(count("setup", PartState::Finished), 1);

    // Each copy writes a line, and a person reads them in one log.
    for number in 1..=3 {
        for id in shop.lab.containers(number, &shop.name("web")) {
            let line = format!("docker exec {id} sh -c 'echo from {number} > /proc/1/fd/1'");
            shop.lab.sh(number, &line);
        }
    }
    let body = ask(format!("/containers/{}/logs?last=100", shop.name("web"))).await;
    let text = String::from_utf8(to_bytes(body, 100_000).await.unwrap().to_vec()).unwrap();
    for (number, copies) in shop.spread("web").into_iter().enumerate() {
        let line = format!("from {}", number + 1);
        assert_eq!(text.matches(&line).count(), copies, "{text}");
    }
    let mut lines =
        ask(format!("/containers/{}/logs?since_ms=0", shop.name("web"))).await.into_data_stream();
    let mut seen = String::new();
    while seen.matches("from ").count() < 3 {
        let more = timeout(Duration::from_secs(10 * lab::slowness()), lines.next()).await;
        seen += std::str::from_utf8(&more.unwrap().unwrap().unwrap()).unwrap();
    }
}

/// The Swarm keeps their containers, and `web` may not know any more what is secret in them.
async fn old_versions_are_not_in_the_log(shop: &Shop<'_>) {
    let kept = |number: usize| {
        let name = shop.name("web");
        let all =
            format!("docker ps -aq --filter status=exited --filter label=dev.podnest.swarm={name}");
        let logs = format!("for id in $({all}); do docker logs $id 2>&1; done");
        shop.lab.sh(number, &logs).contains("from ")
    };
    assert!((1..=3).any(kept), "no server has an old log");
    let hosts = Arc::new(Servers(shop.world.engine.clone()));
    let router = swarm::routes(hosts, CancellationToken::new());
    let servers = shop.servers.join(",");
    let path = format!("/swarm/{servers}/containers/{}/logs?last=40000", shop.name("web"));
    let answer = router.oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(answer.status(), 200);
    let text = to_bytes(answer.into_body(), 10_000_000).await.unwrap().to_vec();
    let text = String::from_utf8(text).unwrap();
    assert!(!text.contains("from "), "{text}");
}

async fn nothing_gets_around(shop: &Shop<'_>) {
    let lab = shop.lab;
    // Other servers, by the ports that a Swarm opens, and the server itself.
    for number in 1..=3 {
        for port in [22, 2377, 7946] {
            let reach = format!("nc -w 2 -z {} {port}", lab.address(number));
            assert!(shop.inside("web", &reach).is_err(), "it reaches port {port} of {number}");
        }
    }
    // The test itself is right: without the firewall it is open.
    let away = |on: &str| {
        for number in 1..=3 {
            lab.sh(number, &format!("/usr/local/lib/podnest/podnest-firewall {on}"));
        }
    };
    away("remove");
    let open = format!("nc -w 2 -z {} 22", lab.address(2));
    let was_open = shop.inside("web", &open);
    away("swarm");
    was_open.unwrap();
    // It goes out through the bridge that the firewall covers, and through no other.
    let ways = shop.inside("web", "ip -4 -o addr | wc -l").unwrap();
    assert_eq!(ways.trim(), "3", "itself, the project, and the way out");
    // The internet is open.
    shop.inside("web", "nc -w 5 -z 1.1.1.1 443").unwrap();

    for number in 1..=3 {
        // Each server's own firewall knows whom to let in, should somebody switch it on.
        let let_in = lab.sh(number, "cat /etc/podnest-safety/swarm.rules");
        for other in 1..=3 {
            assert!(let_in.contains(&lab.address(other)), "server {number}: {let_in}");
        }
        assert!(!let_in.contains("0.0.0.0"), "{let_in}");
        // Nothing listens but SSH, Caddy and the Swarm itself.
        let ports = lab.sh(
            number,
            "docker ps --format '{{.Names}} {{.Ports}}' | grep -- '->' | cut -d' ' -f1",
        );
        assert_eq!(ports, "podnest-caddy");
        // No server but the first downloaded anything, and none by itself.
        let log = lab::try_docker(&["logs", &lab.name(number)]).unwrap();
        assert!(!log.contains("pulling image"), "{log}");
        let events = "docker events --since 1h --until 1s --filter type=image --filter event=pull";
        let pulls = lab.sh(number, events);
        assert!(number == 1 || pulls.is_empty(), "{pulls}");
    }
    let published = "docker service ls -q | xargs docker service inspect -f '{{.Endpoint.Ports}}'";
    assert!(lab.sh(1, published).lines().all(|line| line == "[]"));
}

async fn rules_count_on_every_server(shop: &Shop<'_>) {
    let mut rules = ChangeSiteRules::new(&shop.id);
    rules.block_ips = Some(vec!["0.0.0.0/0".into()]);
    shop.world.act(rules).await;
    lab::patiently(shop.world).await;
    for number in 1..=3 {
        let mut status = 200;
        for _ in 0..10 * lab::slowness() {
            status = shop.visit(number).await.map_or(0, |(status, _)| status);
            if status == 403 {
                break;
            }
            sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(status, 403, "server {number}");
    }
    let mut rules = ChangeSiteRules::new(&shop.id);
    rules.block_ips = Some(Vec::new());
    shop.world.act(rules).await;
    lab::patiently(shop.world).await;
    for number in 1..=3 {
        shop.shows(number, "one", 10).await;
    }
}

/// Two projects cannot reach each other.
async fn apart(world: &World, lab: &Lab, shop: &Shop<'_>) {
    let other = Shop::new(world, lab, &shop.servers, "other", "else").await;
    other.works().await;
    other.shows(3, "else", 15).await;
    let of = "ip -4 -o addr | awk '{print $4}' | cut -d/ -f1 | grep -v 127";
    for address in shop.inside("web", of).unwrap().split_whitespace() {
        let reach = format!("nc -w 2 -z {address} 80");
        assert!(other.inside("store", &reach).is_err(), "{address}");
    }
    // nslookup ends well with an empty answer, so this tries the name for real.
    let name = format!("nc -w 2 -z {} 7000", shop.name("store"));
    assert!(other.inside("web", &name).is_err());
    // It leaves the Swarm, and the firewall stays for the ones that are still there.
    other.set_swarm(false).await;
    other.works().await;
    assert_eq!(placed(world.cx.db.read(), &other.id).await.unwrap(), None);
    assert!(lab.sh(2, "iptables -t mangle -S").contains("-i docker_gwbridge -j PODNEST-OUT"));
}

async fn visitors_see_no_update(shop: &Shop<'_>) {
    let (stop, seen) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let host = format!("{}.apps.test", shop.slug);
    let (client, stopped, count) =
        (browser(&host, &shop.lab.address(1)), stop.clone(), seen.clone());
    let visitor = tokio::spawn(async move {
        let mut lost = Vec::new();
        while !stopped.load(Ordering::Relaxed) {
            match client.get(format!("https://{host}/")).send().await {
                Ok(answer) if answer.status() == 200 => {}
                other => lost.push(format!("{other:?}")),
            }
            count.fetch_add(1, Ordering::Relaxed);
            sleep(Duration::from_millis(20)).await;
        }
        lost
    });
    shop.change(self::shop("two")).await;
    shop.works().await;
    stop.store(true, Ordering::Relaxed);
    let lost = visitor.await.unwrap();
    println!("{} of {} requests were lost: {lost:?}", lost.len(), seen.load(Ordering::Relaxed));
    assert!(lost.len() <= 1, "{lost:?}");
    for number in 1..=3 {
        shop.shows(number, "two", 15).await;
    }
    // What did not change was not started again.
    assert_eq!(shop.inside("store", "grep -c start /data/starts").unwrap().trim(), "1");
}

async fn a_broken_version_goes_back(shop: &Shop<'_>) {
    let broken = self::shop("three").replace("exec httpd", "echo no luck; exit 3; httpd");
    let mut change = ChangeCompose::new(&shop.id);
    change.compose = Some(broken.into());
    change.timeout_seconds = Some(20 * lab::slowness() as u32);
    shop.world.act(change).await;
    let deploy = shop.deploy().await;
    assert_eq!(deploy.state, DeployState::Failed);
    let reason = deploy.reason.unwrap();
    assert!(reason.contains("exit code 3") && reason.contains("no luck"), "{reason}");
    for number in 1..=3 {
        shop.shows(number, "two", 30).await;
    }
    let mut change = ChangeCompose::new(&shop.id);
    change.compose = Some(self::shop("two").into());
    change.timeout_seconds = Some(300 * lab::slowness() as u32);
    shop.world.act(change).await;
}

/// Part 3: servers are lost, also the project's own one.
#[test]
#[ignore = "needs privileged containers and minutes"]
fn a_lost_server_is_replaced() {
    run(async {
        let lab = Lab::start(3).await;
        let world = World::new().await;
        let ids = add_servers(&world, &lab).await;
        let shop = Shop::new(&world, &lab, &ids, "shop", "one").await;
        shop.works().await;

        // Podnest alone does not reach a server. The Swarm does, so everything goes on there.
        let web = shop.name("web");
        let before = lab.containers(3, &web);
        assert!(!before.is_empty());
        lab.sh(3, "pkill sshd");
        swarm::repair(&world.engine).await.unwrap();
        sleep(Duration::from_secs(3)).await;
        assert_eq!(lab.containers(3, &web), before);
        assert!(placed(world.cx.db.read(), &shop.id).await.unwrap().unwrap().servers.len() == 3);
        lab.sh(3, "/usr/sbin/sshd");

        // Without the firewall nothing may stay.
        let script = "/usr/local/lib/podnest/podnest-firewall";
        lab.sh(3, &format!("mv {script} /away; iptables -t mangle -F FORWARD"));
        swarm::repair(&world.engine).await.unwrap();
        lab.until(30, "it leaves", || lab.containers(3, &web).is_empty()).await;
        lab.sh(3, &format!("mv /away {script}; {script}"));
        swarm::repair(&world.engine).await.unwrap();
        shop.shows(3, "one", 30).await;

        lab.kill(2);
        // Visitors of the others see it almost at once.
        shop.shows(1, "one", 10).await;
        shop.shows(3, "one", 10).await;
        let copies = |numbers: &[usize]| {
            numbers.iter().map(|number| lab.containers(*number, &web).len()).sum::<usize>()
        };
        lab.until(60, "three copies on two servers", || copies(&[1, 3]) == 3).await;
        swarm::repair(&world.engine).await.unwrap();
        lab.back(2).await;
        lab.until(60, "the Swarm sees it", || {
            let nodes = lab.sh(1, "docker node ls --format '{{.Status}}'");
            nodes.lines().all(|status| status == "Ready")
        })
        .await;
        swarm::repair(&world.engine).await.unwrap();
        shop.shows(2, "one", 30).await;

        // Now the project's own server. Its data waits there, the website goes on.
        lab.kill(1);
        shop.shows(3, "one", 15).await;
        lab.until(60, "three copies on two servers", || copies(&[2, 3]) == 3).await;
        swarm::repair(&world.engine).await.unwrap();
        shop.shows(2, "one", 15).await;
        let store = shop.name("store");
        assert_eq!(lab.containers(2, &store).len() + lab.containers(3, &store).len(), 0);
        lab.back(1).await;
        lab.until(90, "the data is back", || lab.containers(1, &store).len() == 1).await;
        assert_eq!(shop.inside("store", "grep -c start /data/starts").unwrap().trim(), "2");
        swarm::repair(&world.engine).await.unwrap();
        shop.shows(1, "one", 30).await;

        // A server that leaves the Swarm lets the others in no longer, although the project goes on.
        assert!(!lab.sh(3, "cat /etc/podnest-safety/swarm.rules").is_empty());
        lab.sh(3, "docker swarm leave --force");
        closes(&world, &lab, 3).await;
        assert!(!lab.sh(1, "cat /etc/podnest-safety/swarm.rules").is_empty());

        // With one of three managers, nobody can decide. What runs keeps running.
        lab.kill(2);
        lab.kill(3);
        let refused = async || {
            let deploy = shop.deploy().await;
            assert_eq!(deploy.state, DeployState::Failed);
            deploy.reason.unwrap()
        };
        let mut reason = refused().await;
        if reason.contains("Try again") {
            // It asked in the moment in which the others went.
            sleep(Duration::from_secs(20)).await;
            reason = refused().await;
        }
        assert!(reason.contains("too many of its managers"), "{reason}");
        assert_eq!(lab.containers(1, &store).len(), 1);
    });
}
