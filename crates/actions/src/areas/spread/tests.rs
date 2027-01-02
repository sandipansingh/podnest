use podnest_db::{
    entities::{environments, jobs},
    kinds::ScopeType,
    testing::both,
};

use super::*;
use crate::{
    LOCAL_SERVER, Outcome,
    areas::{
        moves::MoveService,
        ports::{PortProtocol, SetPorts, WantedPort},
        projects::CreateProject,
        servers::{OFFLINE, WAITING},
        services::{AppSettings, ChangeService, CreateService},
        teams::limits::{Amounts, CreateLimit},
        volumes::{CreateVolume, DeleteVolume, RestoreVolume},
    },
    run,
    testing::Team,
    undo,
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
        let project = CreateProject::new(&team.id, "Shop");
        let project = done(run(&cx, &team.owner, project).await).id;
        let environment = environments::Entity::find()
            .filter(environments::Column::ProjectId.eq(project))
            .one(cx.db.read())
            .await
            .unwrap()
            .unwrap()
            .id;
        let new = CreateService::new(&environment, ServiceKind::App, "Web");
        let app = done(run(&cx, &team.owner, new).await).id;
        let shop = Self { cx, team, environment, app };
        for (id, status) in [("srv_b", ONLINE), ("srv_c", ONLINE)] {
            shop.server(id, None, status).await;
        }
        shop
    }

    async fn server(&self, id: &str, team_id: Option<&str>, status: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        servers::Entity::insert(servers::ActiveModel {
            id: Set(id.into()),
            team_id: Set(team_id.map(str::to_owned)),
            name: Set(format!("Server {id}")),
            kind: Set(ServerKind::Ssh),
            host: Set(Some(format!("{id}.example.com"))),
            status: Set(status.into()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn set_status(&self, id: &str, status: &str) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let change = servers::ActiveModel {
            id: Set(id.into()),
            status: Set(status.into()),
            ..Default::default()
        };
        servers::Entity::update(change).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn to(&self, servers: &[&str]) -> Result<Outcome<Ref>> {
        run(&self.cx, &self.team.owner, Spread::new(&self.app, servers.iter().copied())).await
    }

    async fn refused(&self, servers: &[&str]) -> String {
        self.to(servers).await.map(|_| ()).expect_err("refused").public_message()
    }

    async fn limit(&self, memory_mb: i64) {
        let most = Amounts::memory(memory_mb);
        let limit = CreateLimit::new(ScopeType::Team, &self.team.id, most);
        run(&self.cx, &self.team.owner, limit).await.unwrap();
    }

    async fn copies(&self) -> Vec<String> {
        copies_of(self.cx.db.read(), &self.app).await.unwrap()
    }

    async fn warnings(&self, servers: &[&str]) -> String {
        let tx = self.cx.db.begin_write().await.unwrap();
        let action = Spread::new(&self.app, servers.iter().copied());
        action.preview(&tx).await.unwrap().warnings.join("\n")
    }
}

fn done(result: Result<Outcome<Ref>>) -> Ref {
    match result.unwrap() {
        Outcome::Done { value, .. } => value,
        _ => panic!("it waits for approval"),
    }
}

#[tokio::test]
async fn an_app_that_speaks_https_inside_stays_on_one_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let https = async |on: bool| {
            let mut change = ChangeService::new(&shop.app);
            change.settings = [("https_inside".to_owned(), json!(on))].into();
            run(&shop.cx, &shop.team.owner, change).await.map(|_| ())
        };
        https(true).await.unwrap();
        assert!(shop.refused(&["srv_b"]).await.contains("HTTPS inside"));
        https(false).await.unwrap();
        done(shop.to(&["srv_b"]).await);
        assert!(https(true).await.unwrap_err().public_message().contains("several servers"));
    })
    .await;
}

#[tokio::test]
async fn a_server_without_copies_gets_a_new_key_next_time() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let word = async |id: &str| {
            let keys = super::keys(&shop.cx, shop.cx.db.read()).await.unwrap();
            keys.get(id).map(|key| key.word.expose().to_owned())
        };
        let forget = async || {
            let tx = shop.cx.db.begin_write().await.unwrap();
            forget_keys(&tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        done(shop.to(&["srv_b", "srv_c"]).await);
        let (b, c) = (word("srv_b").await, word("srv_c").await);
        done(shop.to(&["srv_c"]).await);
        // Visitors still leave it, so it stays for now.
        assert_eq!(word("srv_b").await, b);
        forget().await;
        assert_eq!((word("srv_b").await, word("srv_c").await), (None, c));
        done(shop.to(&["srv_b", "srv_c"]).await);
        let new = word("srv_b").await;
        assert!(new.is_some() && new != b);
        done(shop.to(&[]).await);
        forget().await;
        assert_eq!((word("srv_b").await, word("srv_c").await), (None, None));
    })
    .await;
}

#[tokio::test]
async fn an_app_gets_copies_and_goes_back_to_one_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        done(shop.to(&["srv_b", "srv_c"]).await);
        assert_eq!(shop.copies().await, ["srv_b", "srv_c"]);
        let keys = keys(&shop.cx, shop.cx.db.read()).await.unwrap();
        let (b, c) = (&keys["srv_b"], &keys["srv_c"]);
        assert!(b.number != c.number && b.word.expose() != c.word.expose());
        assert!(b.word.expose().len() == 64 && b.certificate != c.certificate);

        done(shop.to(&["srv_c"]).await);
        assert_eq!(shop.copies().await, ["srv_c"]);
        let jobs = jobs::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let mine: Vec<_> = jobs.iter().filter(|job| job.payload.0["handler"] == HANDLER).collect();
        assert_eq!(mine.len(), 2);
        let leaves: Vec<_> = jobs.iter().filter(|job| job.payload.0["handler"] == LEAVE).collect();
        assert_eq!(leaves.len(), 1);
        assert_eq!(leaves[0].payload.0["left"], json!(["srv_b"]));
        // Going to another version cancels what waits in the app's line, but not this.
        assert_ne!(leaves[0].group_key, Some(switch_group(&shop.app)));
        assert!(is_leaving(shop.cx.db.read(), &shop.app).await.unwrap());
        assert!(mine.iter().all(|job| job.group_key == Some(switch_group(&shop.app))));
        // The key of a server stays, so nothing has to agree on a new one.
        let Outcome::Done { audit_event_id, .. } = shop.to(&["srv_b", "srv_c"]).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        undo(&shop.cx, &shop.team.owner, &audit_event_id).await.unwrap();
        assert_eq!(shop.copies().await, ["srv_c"]);
        let again = super::keys(&shop.cx, shop.cx.db.read()).await.unwrap();
        assert_eq!(again["srv_b"].word.expose(), b.word.expose());
        done(shop.to(&[]).await);
        assert!(shop.copies().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn it_is_refused_with_a_plain_reason() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        assert!(shop.refused(&[LOCAL_SERVER]).await.contains("own server"));
        shop.server("srv_new", None, WAITING).await;
        assert!(shop.refused(&["srv_new"]).await.contains("cannot reach"));
        shop.server("srv_other", Some(&Team::add(&shop.cx, "Other").await.id), ONLINE).await;
        assert!(shop.refused(&["srv_other"]).await.contains("server"));
        assert!(shop.refused(&["srv_none"]).await.contains("server"));

        // A server that is there already may be away, and the others can still change.
        // Its copies share its visitors, so it needs some, and keeps them while it has copies.
        let reach = async |value: &str| {
            let mut change = ChangeService::new(&shop.app);
            change.settings = [("reach".into(), json!(value))].into();
            run(&shop.cx, &shop.team.owner, change).await.map(|_| ())
        };
        reach("private").await.unwrap();
        assert!(shop.refused(&["srv_b"]).await.contains("everyone can open"));
        reach("public").await.unwrap();
        done(shop.to(&["srv_b"]).await);
        let refused = reach("nobody").await.unwrap_err();
        assert!(refused.public_message().contains("several servers"), "{refused}");
        shop.set_status("srv_b", OFFLINE).await;
        done(shop.to(&["srv_b", "srv_c"]).await);
        // An app cannot move while it has copies.
        let away = MoveService::new(&shop.app, "srv_c");
        let refused = run(&shop.cx, &shop.team.owner, away).await.map(|_| ()).unwrap_err();
        assert!(refused.public_message().contains("several servers"), "{refused}");

        let tx = shop.cx.db.begin_write().await.unwrap();
        volumes::Entity::insert(volumes::ActiveModel {
            id: Set("vol_1".into()),
            service_id: Set(shop.app.clone()),
            name: Set("data".into()),
            mount_path: Set("/data".into()),
            kind: Set(podnest_db::kinds::VolumeKind::Volume),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(shop.refused(&["srv_c"]).await.contains("keeps data in a volume"));
        // The way back is always open.
        done(shop.to(&[]).await);

        let database = CreateService::new(&shop.environment, ServiceKind::Compose, "Stack");
        if let Ok(stack) = run(&shop.cx, &shop.team.owner, database).await {
            let spread = Spread::new(done(Ok(stack)).id, ["srv_c"]);
            let refused = run(&shop.cx, &shop.team.owner, spread).await.map(|_| ());
            assert!(refused.unwrap_err().public_message().contains("Only an app"));
        }
    })
    .await;
}

#[tokio::test]
async fn above_a_limit_an_app_gets_no_more_servers_but_can_leave_them() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        done(shop.to(&["srv_b"]).await);
        shop.limit(100).await;
        assert!(shop.refused(&["srv_b", "srv_c"]).await.contains("100 MB of memory"));
        assert_eq!(shop.copies().await, ["srv_b"]);
        done(shop.to(&[]).await);
        assert!(shop.copies().await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn an_app_with_copies_gets_no_volume() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (app, owner) = (shop.app.clone(), &shop.team.owner);
        let volume = done(run(&shop.cx, owner, CreateVolume::new(&app, "data", "/data")).await).id;
        assert!(shop.refused(&["srv_b"]).await.contains("keeps data in a volume"));
        let delete = DeleteVolume { service_id: app.clone(), id: volume.clone() };
        done(run(&shop.cx, owner, delete).await);
        done(shop.to(&["srv_b"]).await);

        let why = |result: Result<Outcome<Ref>>| {
            result.map(|_| ()).expect_err("refused").public_message()
        };
        let new = why(run(&shop.cx, owner, CreateVolume::new(&app, "more", "/more")).await);
        assert!(new.contains("runs on several servers"), "{new}");
        let restore = || RestoreVolume { id: volume.clone() };
        let back = why(run(&shop.cx, owner, restore()).await);
        assert!(back.contains("runs on several servers"), "{back}");
        done(shop.to(&[]).await);
        done(run(&shop.cx, owner, restore()).await);
    })
    .await;
}

#[tokio::test]
async fn each_copy_counts_in_the_limits() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let one = AppSettings::default().memory_mb as i64;
        // Room for the app itself and one copy.
        shop.limit(2 * one).await;
        done(shop.to(&["srv_b"]).await);
        assert!(shop.refused(&["srv_b", "srv_c"]).await.contains("MB of memory"));
        assert_eq!(shop.copies().await, ["srv_b"]);
        done(shop.to(&[]).await);
    })
    .await;
}

#[tokio::test]
async fn a_person_learns_what_a_copy_cannot_do() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = CreateService::new(&shop.environment, ServiceKind::App, "Mail");
        done(run(&shop.cx, &shop.team.owner, new).await);
        let warnings = shop.warnings(&["srv_b"]).await;
        for part in ["443 of Server srv_b (srv_b.example.com)", "sign-ins", "names: Mail"] {
            assert!(warnings.contains(part), "{warnings}");
        }
        assert_eq!(shop.warnings(&[]).await, "");
    })
    .await;
}

/// Changes how many copies run on each server.
fn copies_here(app: &str, copies: u16) -> ChangeService {
    let mut change = ChangeService::new(app);
    change.settings.insert("copies".to_owned(), json!(copies));
    change
}

#[tokio::test]
async fn each_copy_on_a_server_counts_in_the_limits() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let one = AppSettings::default().memory_mb as i64;
        shop.limit(4 * one).await;
        let refused = |result: Result<Outcome<Ref>>| {
            result.map(|_| ()).expect_err("refused").public_message()
        };
        let five = run(&shop.cx, owner, copies_here(&shop.app, 5)).await;
        assert!(refused(five).contains("MB of memory"));
        done(run(&shop.cx, owner, copies_here(&shop.app, 2)).await);
        // Two on each of two servers.
        done(shop.to(&["srv_b"]).await);
        assert!(shop.refused(&["srv_b", "srv_c"]).await.contains("MB of memory"));
        let three = run(&shop.cx, owner, copies_here(&shop.app, 3)).await;
        assert!(refused(three).contains("MB of memory"));
        done(run(&shop.cx, owner, copies_here(&shop.app, 1)).await);
    })
    .await;
}

#[tokio::test]
async fn several_copies_and_a_volume_exclude_each_other() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (app, owner) = (&shop.app, &shop.team.owner);
        let refused = |result: Result<Outcome<Ref>>| {
            result.map(|_| ()).expect_err("refused").public_message()
        };
        let volume = done(run(&shop.cx, owner, CreateVolume::new(app, "data", "/data")).await).id;
        let two = refused(run(&shop.cx, owner, copies_here(app, 2)).await);
        assert!(two.contains("keeps data in a volume"), "{two}");
        done(run(&shop.cx, owner, copies_here(app, 1)).await);
        done(run(&shop.cx, owner, DeleteVolume { service_id: app.clone(), id: volume }).await);
        done(run(&shop.cx, owner, copies_here(app, 2)).await);
        let new = refused(run(&shop.cx, owner, CreateVolume::new(app, "more", "/more")).await);
        assert!(new.contains("one copy"), "{new}");
    })
    .await;
}

#[tokio::test]
async fn several_copies_and_a_port_exclude_each_other() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (app, owner) = (&shop.app, &shop.team.owner);
        let refused = |result: Result<Outcome<Ref>>| {
            result.map(|_| ()).expect_err("refused").public_message()
        };
        let ports = |ports: Vec<WantedPort>| SetPorts { service_id: app.clone(), ports };
        let game =
            WantedPort { container: 7777, protocol: PortProtocol::Udp, ..Default::default() };
        done(run(&shop.cx, owner, ports(vec![game])).await);
        let two = refused(run(&shop.cx, owner, copies_here(app, 2)).await);
        assert!(two.contains("ports of the server"), "{two}");
        done(run(&shop.cx, owner, ports(vec![])).await);
        done(run(&shop.cx, owner, copies_here(app, 2)).await);
        let game = refused(run(&shop.cx, owner, ports(vec![game])).await);
        assert!(game.contains("several copies"), "{game}");
    })
    .await;
}

fn up_to(app: &str, most: Option<u16>) -> ChangeService {
    let mut change = ChangeService::new(app);
    change.settings.insert("most_copies".to_owned(), json!(most));
    change
}

#[tokio::test]
async fn the_highest_number_of_copies_counts() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (app, owner) = (&shop.app, &shop.team.owner);
        let refused = |result: Result<Outcome<Ref>>| {
            result.map(|_| ()).expect_err("refused").public_message()
        };
        // Each has 512 MB.
        shop.limit(1536).await;
        let four = refused(run(&shop.cx, owner, up_to(app, Some(4))).await);
        assert!(four.contains("memory"), "{four}");
        done(run(&shop.cx, owner, up_to(app, Some(3))).await);

        let away = shop.refused(&["srv_b"]).await;
        assert!(away.contains("when it is busy"), "{away}");
        let volume = refused(run(&shop.cx, owner, CreateVolume::new(app, "data", "/data")).await);
        assert!(volume.contains("one copy"), "{volume}");
        let game =
            WantedPort { container: 7777, protocol: PortProtocol::Udp, ..Default::default() };
        let ports = |ports: Vec<WantedPort>| SetPorts { service_id: app.clone(), ports };
        let port = refused(run(&shop.cx, owner, ports(vec![game])).await);
        assert!(port.contains("several copies"), "{port}");

        done(run(&shop.cx, owner, up_to(app, None)).await);
        done(run(&shop.cx, owner, ports(vec![game])).await);
        let port = refused(run(&shop.cx, owner, up_to(app, Some(2))).await);
        assert!(port.contains("ports of the server"), "{port}");
        done(run(&shop.cx, owner, ports(vec![])).await);
        done(shop.to(&["srv_b"]).await);
        let away = refused(run(&shop.cx, owner, up_to(app, Some(2))).await);
        assert!(away.contains("several servers"), "{away}");
    })
    .await;
}

#[tokio::test]
async fn an_app_with_grpc_stays_on_one_server() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let grpc = |on: bool| {
            let mut change = ChangeService::new(&shop.app);
            change.settings.insert("grpc".to_owned(), if on { json!(true) } else { json!(null) });
            change
        };
        let owner = &shop.team.owner;
        done(run(&shop.cx, owner, grpc(true)).await);
        assert!(shop.refused(&["srv_b"]).await.contains("gRPC"));
        done(run(&shop.cx, owner, grpc(false)).await);
        done(shop.to(&["srv_b"]).await);
        let refused = run(&shop.cx, owner, grpc(true)).await.map(|_| ()).expect_err("refused");
        assert!(refused.public_message().contains("several servers"), "{refused}");
    })
    .await;
}

#[test]
fn the_number_of_copies_has_an_end() {
    for (copies, fits) in [(0, false), (1, true), (10, true), (11, false)] {
        let read = AppSettings::read(&json!({ "copies": copies }));
        assert_eq!(read.is_ok(), fits, "{copies}");
    }
    for (most, fits) in [(1, false), (2, true), (10, true), (11, false)] {
        let read = AppSettings::read(&json!({ "copies": 2, "most_copies": most }));
        assert_eq!(read.is_ok(), fits, "{most}");
    }
    assert_eq!(AppSettings::read(&json!({})).unwrap().copies, 1);
}
