use podnest_db::{
    entities::environments,
    kinds::{ServerKind, VolumeKind},
    sea_orm::sea_query::Expr,
    testing::both,
};

use super::*;
use crate::{
    Outcome,
    areas::{
        copies::DuplicateService,
        gate::SetLoginGate,
        moves::MoveService,
        projects::CreateProject,
        servers::ONLINE,
        services::{ChangeService, CreateService, DeleteService},
        volumes::AddServerFolder,
    },
    run,
    testing::Team,
};

struct Shop {
    cx: Cx,
    team: Team,
    environment: String,
    app: String,
}

impl Shop {
    async fn new(db: podnest_db::Db) -> Self {
        let (cx, team) = Team::new(db).await;
        let project = done(run(&cx, &team.owner, CreateProject::new(&team.id, "Shop")).await).id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let mut shop = Self { cx, team, environment, app: String::new() };
        shop.app = shop.new_app("Game").await;
        shop
    }

    async fn new_app(&self, name: &str) -> String {
        let new = CreateService::new(&self.environment, ServiceKind::App, name);
        done(run(&self.cx, &self.team.owner, new).await).id
    }

    async fn set(&self, app: &str, ports: &[(u16, Option<u16>)]) -> Result<Vec<u16>> {
        run(&self.cx, &self.team.owner, set(app, ports)).await?;
        Ok(of(self.cx.db.read(), app).await?.iter().map(|port| port.server).collect())
    }

    async fn refused(&self, ports: &[(u16, Option<u16>)]) -> String {
        self.set(&self.app, ports).await.expect_err("it must be refused").public_message()
    }

    async fn warnings<A: Action>(&self, action: A) -> String {
        let tx = self.cx.db.begin_write().await.unwrap();
        action.preview(&tx).await.unwrap().warnings.join("\n")
    }

    /// Another server, whose SSH has the port 2222.
    async fn server(&self, team_id: Option<&str>) {
        let tx = self.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set("two".into()),
            team_id: Set(team_id.map(str::to_owned)),
            name: Set("Server two".into()),
            kind: Set(ServerKind::Ssh),
            host: Set(Some("192.0.2.7".into())),
            port: Set(Some(2222)),
            status: Set(ONLINE.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn is_on(&self, app: &str, server: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        services::Entity::update_many()
            .col_expr(services::Column::ServerId, Expr::value(server))
            .filter(services::Column::Id.eq(app))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

fn set(app: &str, ports: &[(u16, Option<u16>)]) -> SetPorts {
    let port = |&(container, server)| WantedPort { container, server, ..Default::default() };
    SetPorts { service_id: app.into(), ports: ports.iter().map(port).collect() }
}

fn done(result: Result<Outcome<Ref>>) -> Ref {
    match result.unwrap() {
        Outcome::Done { value, .. } => value,
        _ => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn a_port_belongs_to_one_app() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert_eq!(
            shop.set(&shop.app, &[(1, None), (2, Some(20_000))]).await.unwrap(),
            [20_000, 20_001]
        );
        let other = shop.new_app("Mail").await;
        let taken = shop.set(&other, &[(1, Some(20_000))]).await.unwrap_err().public_message();
        assert!(taken.contains("already uses the port 20000"), "{taken}");
        assert_eq!(shop.set(&other, &[(1, None)]).await.unwrap(), [20_002]);
        // UDP is a world of its own.
        let udp = WantedPort {
            container: 1,
            server: Some(20_000),
            protocol: PortProtocol::Udp,
            ..Default::default()
        };
        let udp = SetPorts { service_id: other.clone(), ports: vec![udp] };
        run(&shop.cx, &shop.team.owner, udp).await.unwrap();

        // In the bin, it keeps them for the day it comes back.
        run(&shop.cx, &shop.team.owner, DeleteService { id: shop.app.clone() }).await.unwrap();
        assert!(shop.set(&other, &[(1, Some(20_000))]).await.is_err());
        // Another server has ports of its own.
        shop.server(None).await;
        shop.is_on(&other, "two").await;
        assert_eq!(shop.set(&other, &[(1, Some(20_000))]).await.unwrap(), [20_000]);
    })
    .await;
}

#[tokio::test]
async fn ports_of_the_server_are_refused() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        for port in [22, 80, 443] {
            assert!(shop.refused(&[(1, Some(port))]).await.contains("needs its port"));
        }
        assert!(shop.refused(&[(0, None)]).await.contains("from 1 to 65535"));
        assert!(shop.refused(&[(1, Some(0))]).await.contains("from 1 to 65535"));
        assert!(shop.refused(&[(1, None), (1, None)]).await.contains("only once"));
        assert!(shop.refused(&[(1, Some(3000)), (2, Some(3000))]).await.contains("only once"));
        let many: Vec<_> = (1..=51).map(|port| (port, None)).collect();
        assert!(shop.refused(&many).await.contains("at most 50"));
        // The first team owns this server.
        assert_eq!(shop.set(&shop.app, &[(25, Some(25))]).await.unwrap(), [25]);

        shop.server(None).await;
        shop.is_on(&shop.app, "two").await;
        assert!(shop.refused(&[(1, Some(2222))]).await.contains("needs its port 2222"));
        let other = Team::add(&shop.cx, "other").await;
        let tx = shop.cx.db.begin_write().await.unwrap();
        servers::Entity::update_many()
            .col_expr(servers::Column::TeamId, Expr::value(&*other.id))
            .filter(servers::Column::Id.eq("two"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(shop.refused(&[(25, Some(25))]).await.contains("Only the team that owns"));
    })
    .await;
}

#[tokio::test]
async fn people_hear_that_nothing_guards_a_port() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let ports = || set(&shop.app, &[(1, Some(3000))]);
        let warnings = shop.warnings(ports()).await;
        assert!(warnings.contains("Everyone on the internet"), "{warnings}");
        assert!(warnings.contains("firewall") && !warnings.contains("login page"), "{warnings}");
        let gate = || SetLoginGate { service_id: shop.app.clone(), on: true };
        assert!(!shop.warnings(gate()).await.contains("3000"));
        run(&shop.cx, &shop.team.owner, gate()).await.unwrap();
        assert!(shop.warnings(ports()).await.contains("login page"));
        run(&shop.cx, &shop.team.owner, ports()).await.unwrap();
        assert!(shop.warnings(gate()).await.contains("3000"));
    })
    .await;
}

#[tokio::test]
async fn people_hear_that_a_port_opens_an_app_without_visitors() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let reach = |value: &str| {
            let mut change = ChangeService::new(&shop.app);
            change.settings = [("reach".into(), json!(value))].into();
            change
        };
        let ports = || set(&shop.app, &[(7000, Some(7000))]);
        assert!(!shop.warnings(reach("private")).await.contains("ports"));
        assert!(!shop.warnings(ports()).await.contains("visitors cannot open it"));
        done(run(&shop.cx, &shop.team.owner, ports()).await);
        for value in ["private", "nobody"] {
            let warnings = shop.warnings(reach(value)).await;
            assert!(warnings.contains("everyone can still reach port 7000."), "{warnings}");
        }
        done(run(&shop.cx, &shop.team.owner, reach("private")).await);
        assert!(shop.warnings(ports()).await.contains("visitors cannot open it"));
        assert!(!shop.warnings(set(&shop.app, &[])).await.contains("visitors cannot open it"));
    })
    .await;
}

/// The same, but only the server itself can reach them.
fn set_local(app: &str, ports: &[(u16, Option<u16>)]) -> SetPorts {
    let mut set = set(app, ports);
    set.ports.iter_mut().for_each(|port| port.local_only = true);
    set
}

#[tokio::test]
async fn a_port_only_on_the_server_is_not_called_open() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let gate = || SetLoginGate { service_id: shop.app.clone(), on: true };
        let hide = || {
            let mut change = ChangeService::new(&shop.app);
            change.settings = [("reach".into(), json!("private"))].into();
            change
        };
        let local = || set_local(&shop.app, &[(1, Some(3000))]);
        let warnings = shop.warnings(local()).await;
        assert!(warnings.contains("Only the server itself can reach port 3000"), "{warnings}");
        assert!(!warnings.contains("Everyone"), "{warnings}");
        run(&shop.cx, &shop.team.owner, local()).await.unwrap();
        let saved = of(shop.cx.db.read(), &shop.app).await.unwrap();
        assert!(saved[0].local_only, "{saved:?}");
        // What closes the website does not leave this one open.
        assert!(!shop.warnings(gate()).await.contains("3000"));
        assert!(!shop.warnings(hide()).await.contains("3000"));

        // With one of each, people hear which is which.
        let mut mixed = local();
        mixed.ports.extend(set(&shop.app, &[(2, Some(4000))]).ports);
        let warnings = shop.warnings(mixed.clone()).await;
        assert!(warnings.contains("can reach port 4000, also past"), "{warnings}");
        assert!(warnings.contains("Only the server itself can reach port 3000"), "{warnings}");
        run(&shop.cx, &shop.team.owner, mixed).await.unwrap();
        for warnings in [shop.warnings(gate()).await, shop.warnings(hide()).await] {
            assert!(warnings.contains("4000") && !warnings.contains("3000"), "{warnings}");
        }

        // Still one port of the server, also for the other kind.
        let other = shop.new_app("Mail").await;
        for wanted in [set(&other, &[(1, Some(3000))]), set_local(&other, &[(1, Some(4000))])] {
            let error = run(&shop.cx, &shop.team.owner, wanted).await.map(drop).unwrap_err();
            assert!(error.public_message().contains("already uses the port"), "{error}");
        }
    })
    .await;
}

/// Also in the audit log: undo compares what is there now with what it saved then.
/// The same, but only at one address of the server.
fn set_at(app: &str, server: u16, address: &str) -> SetPorts {
    let mut set = set(app, &[(1, Some(server))]);
    set.ports[0].address = Some(address.parse().unwrap());
    set
}

#[tokio::test]
async fn a_port_at_one_address_is_called_what_it_is() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let at = |address: &str| set_at(&shop.app, 3000, address);
        for address in ["100.101.102.103", "10.8.0.1", "192.168.1.9", "fd7a::7"] {
            let warnings = shop.warnings(at(address)).await;
            let named = format!("of that address can reach port 3000 (at {address})");
            assert!(warnings.contains(&named), "{warnings}");
            assert!(!warnings.contains("Everyone on the internet"), "{warnings}");
        }
        // Everyone reaches the server at this one.
        for address in ["203.0.113.7", "100.1.2.3", "2001:db8::7"] {
            let warnings = shop.warnings(at(address)).await;
            assert!(
                warnings.contains("Everyone on the internet can reach port 3000"),
                "{warnings}"
            );
        }
        let wrong = [
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "127.9.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "224.0.0.1",
            "169.254.1.1",
            "fe80::1",
            "ff02::1",
            "::ffff:10.0.0.1",
            "255.255.255.255",
        ];
        for address in wrong {
            let error = run(&shop.cx, &shop.team.owner, at(address)).await.map(drop).unwrap_err();
            assert_eq!(error.code(), "invalid", "{address}: {error}");
        }
        let mut both = at("10.8.0.1");
        both.ports[0].local_only = true;
        let error = run(&shop.cx, &shop.team.owner, both).await.map(drop).unwrap_err();
        assert_eq!(error.code(), "invalid");

        run(&shop.cx, &shop.team.owner, at("10.8.0.1")).await.unwrap();
        // An older version reads only what it knows, and must not open the port to everyone.
        let raw = get(shop.cx.db.read(), KEY, &shop.app).await.unwrap().unwrap();
        assert_eq!(raw[0]["local_only"], json!(true));
        let now = of(shop.cx.db.read(), &shop.app).await.unwrap();
        assert_eq!((now[0].local_only, now[0].address.is_some()), (false, true));
        // People in the VPN do not pass the login page either.
        let gate = SetLoginGate { service_id: shop.app.clone(), on: true };
        assert!(shop.warnings(gate).await.contains("3000 (at 10.8.0.1)"));
        // No other server has this address.
        let app = Found::find_active(shop.cx.db.read(), &shop.app).await.unwrap();
        let error = check_move(shop.cx.db.read(), &app, "srv_other").await.unwrap_err();
        assert!(error.public_message().contains("10.8.0.1"), "{error}");
        // Still one port of the server.
        let other = shop.new_app("Mail").await;
        let error = run(&shop.cx, &shop.team.owner, set_at(&other, 3000, "10.9.0.1"));
        let error = error.await.map(drop).unwrap_err();
        assert!(error.public_message().contains("already uses the port"), "{error}");
        // Going back also takes the address back.
        let Undo::Run { args, .. } = ({
            let tx = shop.cx.db.begin_write().await.unwrap();
            set(&shop.app, &[]).apply(&shop.cx, &tx).await.unwrap().1
        }) else {
            panic!("it cannot be undone")
        };
        let back: SetPorts = serde_json::from_value(args).unwrap();
        assert_eq!(back.ports[0].address, Some("10.8.0.1".parse().unwrap()));
        run(&shop.cx, &shop.team.owner, back).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn ports_from_before_the_choice_stay_open_to_everyone() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let old = json!([{ "server": 3000, "container": 1, "protocol": "tcp" }]);
        let tx = shop.cx.db.begin_write().await.unwrap();
        put(&tx, KEY, &shop.app, Some(old.clone())).await.unwrap();
        tx.commit().await.unwrap();
        let ports = of(shop.cx.db.read(), &shop.app).await.unwrap();
        assert!(!ports[0].local_only);
        assert_eq!(describe(&ports), json!({ "ports": old }));

        let tx = shop.cx.db.begin_write().await.unwrap();
        let change = set_local(&shop.app, &[(1, Some(3000))]).preview(&tx).await.unwrap();
        assert_ne!(change.before, change.after);
        assert!(change.warnings.join(" ").contains("restarts now"));
    })
    .await;
}

#[tokio::test]
async fn a_copy_has_no_ports_and_a_move_needs_them_free() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.server(None).await;
        shop.set(&shop.app, &[(1, Some(3000))]).await.unwrap();
        let copy = DuplicateService::new(&shop.app, "Copy");
        assert!(shop.warnings(copy).await.contains("opens on the server stay with it"));
        let copy =
            done(run(&shop.cx, &shop.team.owner, DuplicateService::new(&shop.app, "Copy")).await)
                .id;
        assert!(of(shop.cx.db.read(), &copy).await.unwrap().is_empty());

        shop.is_on(&copy, "two").await;
        shop.set(&copy, &[(1, Some(3000))]).await.unwrap();
        let go = || run(&shop.cx, &shop.team.owner, MoveService::new(&shop.app, "two"));
        let error = go().await.map(drop).unwrap_err().public_message();
        assert!(error.contains("already uses the port 3000"), "{error}");
        shop.set(&copy, &[]).await.unwrap();

        // A folder of the server stays where it is, and so does its app.
        let folder = AddServerFolder::new(&shop.app, "Films", "/mnt/films", true, "/films");
        let folder = done(run(&shop.cx, &shop.team.owner, folder).await).id;
        let error = go().await.map(drop).unwrap_err().public_message();
        assert!(error.contains("folder of its server"), "{error}");
        let row = podnest_db::entities::volumes::Entity::find_by_id(folder);
        let row = row.one(shop.cx.db.read()).await.unwrap().unwrap();
        assert_eq!(
            (row.kind, row.marker_id.as_deref()),
            (VolumeKind::Folder, Some("/mnt/films:ro"))
        );
    })
    .await;
}
