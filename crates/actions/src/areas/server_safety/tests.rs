use podnest_core::Result;
use podnest_db::{
    entities::{jobs, members, roles},
    sea_orm::{EntityTrait, PaginatorTrait, sea_query::Expr},
    testing::both,
};
use serde_json::json;

use super::*;
use crate::{Actor, ActorKind, LOCAL_SERVER, Outcome, preview, run, testing::Team, undo};

const SECOND: &str = "srv_second";

async fn install(db: podnest_db::Db) -> (Cx, Team) {
    let (cx, team) = Team::new(db).await;
    let tx = cx.db.begin_write().await.unwrap();
    servers::Entity::insert(servers::ActiveModel {
        id: Set(SECOND.into()),
        name: Set("Second".into()),
        kind: Set(podnest_db::kinds::ServerKind::Ssh),
        roles: Set(Json(json!(["run"]))),
        builds_at_once: Set(1),
        status: Set("online".into()),
        ..Default::default()
    })
    .exec_without_returning(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (cx, team)
}

#[tokio::test]
async fn on_podnests_own_server_an_ai_does_not_even_look_alone() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let look = |server_id: &str| LookAtServer { server_id: server_id.into(), refresh: false };
        assert!(matches!(run(&cx, &ai, look(SECOND)).await.unwrap(), Outcome::Done { .. }));
        let Outcome::Waiting { change, .. } = run(&cx, &ai, look(LOCAL_SERVER)).await.unwrap()
        else {
            panic!("an AI looked alone")
        };
        // Whoever approves it must know.
        assert!(change.warnings[0].contains("full rights"), "{change:?}");
        assert_eq!(jobs::Entity::find().count(cx.db.read()).await.unwrap(), 1);
        // A role that an Owner made for looking after the other servers.
        let tx = cx.db.begin_write().await.unwrap();
        roles::Entity::insert(roles::ActiveModel {
            id: Set("role_servers".into()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Servers".into()),
            permissions: Set(Json(json!(["servers.*", "server_safety.*"]))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, Expr::value("role_servers"))
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for other in [&team.admin, &team.member] {
            assert!(run(&cx, other, look(LOCAL_SERVER)).await.is_err());
        }
        preview(&cx, &team.member, look(SECOND)).await.unwrap();
        run(&cx, &team.owner, look(LOCAL_SERVER)).await.unwrap();
        assert_eq!(jobs::Entity::find().count(cx.db.read()).await.unwrap(), 2);

        let tx = cx.db.begin_write().await.unwrap();
        save(&tx, LOCAL_SERVER, &report()).await.unwrap();
        tx.commit().await.unwrap();
        let step = Step::Guard { on: true };
        let change = ChangeServerSafety { server_id: LOCAL_SERVER.into(), step };
        let shown = preview(&cx, &team.owner, change).await.unwrap();
        assert!(shown.warnings.iter().any(|one| one.contains("full rights")), "{shown:?}");
    })
    .await;
}

fn port(protocol: Protocol, port: u16) -> NamedPort {
    NamedPort { protocol, port }
}

fn open(port: u16, by: &str, docker: bool) -> OpenPort {
    OpenPort { port, protocol: Protocol::Tcp, by: by.into(), docker, closed: false }
}

fn report() -> Report {
    Report {
        can_change: true,
        can_update: true,
        ssh: Ssh { ports: vec![2222], passwords: Some(true), ..Default::default() },
        ..Default::default()
    }
}

async fn found(cx: &Cx, report: &Report) {
    let tx = cx.db.begin_write().await.unwrap();
    save(&tx, SECOND, report).await.unwrap();
    tx.commit().await.unwrap();
}

fn change(step: Step) -> ChangeServerSafety {
    ChangeServerSafety { server_id: SECOND.into(), step }
}

fn refused<T: std::fmt::Debug>(result: Result<T>) -> String {
    result.unwrap_err().public_message()
}

#[tokio::test]
async fn only_the_first_teams_owner_may_look_or_change() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let other = Team::add(&cx, "other").await;
        found(&cx, &report()).await;
        let look = || LookAtServer { server_id: SECOND.into(), refresh: false };
        for actor in [&team.admin, &team.member, &other.owner] {
            assert!(run(&cx, actor, look()).await.is_err());
            assert!(run(&cx, actor, change(Step::Guard { on: true })).await.is_err());
        }
        assert_eq!(jobs::Entity::find().count(cx.db.read()).await.unwrap(), 0);
        run(&cx, &team.owner, look()).await.unwrap();
        run(&cx, &team.owner, change(Step::Guard { on: true })).await.unwrap();
        assert_eq!(jobs::Entity::find().count(cx.db.read()).await.unwrap(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_server_of_another_team_is_also_only_for_the_first_teams_owner() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let other = Team::add(&cx, "other").await;
        let server = crate::areas::servers::AddServer::new(
            Some(other.id.clone()),
            "Theirs",
            "203.0.113.9",
            22,
            "root",
            None,
        )
        .unwrap();
        let id = server.id().to_owned();
        run(&cx, &other.owner, server).await.unwrap();
        let look = || LookAtServer { server_id: id.clone(), refresh: false };
        assert!(run(&cx, &other.owner, look()).await.is_err());
        run(&cx, &team.owner, look()).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_ai_needs_approval() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        let ai = Actor { kind: crate::ActorKind::Mcp, ..team.key.clone() };
        let outcome = run(&cx, &ai, change(Step::InstallUpdates { docker: false })).await.unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    })
    .await;
}

#[tokio::test]
async fn nothing_is_changed_before_a_look() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let result = preview(&cx, &team.owner, change(Step::Guard { on: true })).await;
        assert!(refused(result).contains("Look at the safety"));
    })
    .await;
}

#[tokio::test]
async fn passwords_stay_while_no_key_works() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        let off = || change(Step::Passwords { on: false });
        assert!(refused(run(&cx, &team.owner, off()).await).contains("locked out"));

        let mut better = report();
        let key = WorkingKey { user: "root".into(), fingerprint: "SHA256:abc".into() };
        better.ssh.working_keys.push(key);
        found(&cx, &better).await;
        let shown = preview(&cx, &team.owner, off()).await.unwrap();
        assert!(shown.warnings[0].contains("root with SHA256:abc"), "{:?}", shown.warnings);
        assert!(shown.warnings[1].contains("10 minutes"), "{:?}", shown.warnings);
        run(&cx, &team.owner, off()).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn the_preview_says_what_the_firewall_closes_and_what_not() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let mut now = report();
        now.open = vec![
            open(80, "caddy", true),
            open(2222, "sshd", false),
            open(3306, "mysqld", false),
            open(5432, "shop-db", true),
            open(9100, "node_exporter", false),
        ];
        found(&cx, &now).await;
        let on = Step::Firewall { on: true, ports: vec![port(Protocol::Tcp, 9100)] };
        let shown = preview(&cx, &team.owner, change(on)).await.unwrap();
        assert!(shown.warnings[0].ends_with("outside: 3306/tcp (mysqld)."), "{:?}", shown.warnings);
        assert!(
            shown.warnings[1].contains("firewall: 5432/tcp (shop-db)."),
            "{:?}",
            shown.warnings
        );

        now.firewall.other = Some("ufw".into());
        found(&cx, &now).await;
        let on = Step::Firewall { on: true, ports: vec![] };
        assert!(refused(preview(&cx, &team.owner, change(on)).await).contains("ufw"));
    })
    .await;
}

#[tokio::test]
async fn wrong_ports_are_refused() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        for ports in [vec![port(Protocol::Tcp, 0)], vec![port(Protocol::Udp, 53); 101]] {
            let on = change(Step::Firewall { on: true, ports });
            assert_eq!(preview(&cx, &team.owner, on).await.unwrap_err().code(), "invalid");
        }
    })
    .await;
}

#[tokio::test]
async fn a_change_is_undone_to_how_the_server_was() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        let ports = vec![port(Protocol::Udp, 51820), port(Protocol::Tcp, 9100)];
        let on = Step::Firewall { on: true, ports: ports.clone() };
        let done = run(&cx, &team.owner, change(on)).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!("it waits") };

        // It took itself back, so there is nothing to undo.
        assert!(undo(&cx, &team.owner, &audit_event_id).await.is_err());

        let mut now = report();
        now.firewall = Firewall { on: true, ports, other: None };
        found(&cx, &now).await;
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        let steps: Vec<_> = jobs::Entity::find().all(cx.db.read()).await.unwrap();
        let steps: Vec<_> = steps.iter().map(|job| &job.payload.0["step"]).collect();
        assert!(
            steps.contains(&&json!({ "what": "firewall", "on": false, "ports": [] })),
            "{steps:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn updates_cannot_be_undone_and_docker_is_warned_about() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        let all = || change(Step::InstallUpdates { docker: true });
        let shown = preview(&cx, &team.owner, all()).await.unwrap();
        assert!(shown.warnings[0].contains("every app is offline"));
        let done = run(&cx, &team.owner, all()).await.unwrap();
        let Outcome::Done { audit_event_id, .. } = done else { panic!("it waits") };
        assert!(refused(undo(&cx, &team.owner, &audit_event_id).await).contains("Older versions"));
    })
    .await;
}

#[tokio::test]
async fn images_are_scanned_on_every_server_but_only_for_the_first_teams_owner() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        for server_id in [LOCAL_SERVER, SECOND] {
            let scan = || ScanImages { server_id: server_id.into() };
            assert!(run(&cx, &team.member, scan()).await.is_err());
            run(&cx, &team.owner, scan()).await.unwrap();
        }
        assert_eq!(jobs::Entity::find().count(cx.db.read()).await.unwrap(), 2);

        let tx = cx.db.begin_write().await.unwrap();
        for at in [1, 2] {
            let report = ImageReport { at, apps: Vec::new() };
            save_images(&tx, SECOND, &report).await.unwrap();
        }
        tx.commit().await.unwrap();
        assert_eq!(read_images(cx.db.read(), SECOND).await.unwrap().unwrap().at, 2);
        assert_eq!(read_images(cx.db.read(), LOCAL_SERVER).await.unwrap(), None);
        assert_eq!(read(cx.db.read(), SECOND).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn a_change_that_waits_comes_first() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let pending = Some(Pending { kind: PendingKind::Firewall, since: 1, until: 2 });
        found(&cx, &Report { pending, ..report() }).await;
        for step in [Step::InstallUpdates { docker: false }, Step::Guard { on: true }] {
            assert!(refused(preview(&cx, &team.owner, change(step)).await).contains("still waits"));
        }
        let unblock = Step::Unblock { address: [192, 0, 2, 1].into() };
        for step in [Step::Keep, Step::TakeBack, unblock] {
            preview(&cx, &team.owner, change(step)).await.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn crowdsec_is_switched_on_only_where_nobody_else_uses_it() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let mut now = report();
        found(&cx, &now).await;
        let to = |on| change(Step::CrowdSec { on });
        let shown = preview(&cx, &team.owner, to(true)).await.unwrap();
        assert!(shown.warnings[0].contains("also you"), "{:?}", shown.warnings);
        assert!(shown.warnings[1].contains("sends nothing"), "{:?}", shown.warnings);
        assert!(refused(preview(&cx, &team.owner, to(false)).await).contains("did not switch"));

        now.crowdsec.on = true;
        found(&cx, &now).await;
        run(&cx, &team.owner, to(false)).await.unwrap();

        now.crowdsec = CrowdSec { other: true, ..Default::default() };
        found(&cx, &now).await;
        for on in [true, false] {
            assert!(refused(preview(&cx, &team.owner, to(on)).await).contains("leaves it alone"));
        }
        now.crowdsec.other = false;
        now.can_update = false;
        found(&cx, &now).await;
        assert!(refused(preview(&cx, &team.owner, to(true)).await).contains("only on Ubuntu"));
    })
    .await;
}

#[tokio::test]
async fn automatic_updates_leave_docker_out_and_say_so() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        let on = change(Step::AutomaticUpdates { on: true });
        let shown = preview(&cx, &team.owner, on).await.unwrap();
        assert!(shown.warnings[0].contains("Docker is left out"), "{:?}", shown.warnings);
    })
    .await;
}

fn daily_look(server_id: &str, on: bool) -> SetDailyLook {
    SetDailyLook { server_id: server_id.into(), on }
}

#[tokio::test]
async fn a_daily_look_is_a_persons_choice_and_can_be_undone() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        let orders = async || jobs::Entity::find().count(cx.db.read()).await.unwrap();
        let why = refused(run(&cx, &team.owner, daily_look(SECOND, true)).await);
        assert!(why.contains("Look at the safety"), "{why}");
        for cannot in
            [Report { can_update: false, ..report() }, Report { can_change: false, ..report() }]
        {
            found(&cx, &cannot).await;
            let why = refused(run(&cx, &team.owner, daily_look(SECOND, true)).await);
            assert!(why.contains("Ubuntu and Debian"), "{why}");
        }
        found(&cx, &report()).await;
        for other in [&team.admin, &team.member] {
            assert!(run(&cx, other, daily_look(SECOND, true)).await.is_err());
        }
        assert_eq!((daily(cx.db.read(), SECOND).await.unwrap(), orders().await), (None, 0));

        let Outcome::Done { audit_event_id, .. } =
            run(&cx, &team.owner, daily_look(SECOND, true)).await.unwrap()
        else {
            panic!("it waits for approval")
        };
        assert!(daily(cx.db.read(), SECOND).await.unwrap().is_some());
        let job = jobs::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        assert_eq!(job.payload.0, json!({ "handler": LookAtServer::NAME, "refresh": true }));
        // A second click orders nothing more.
        run(&cx, &team.owner, daily_look(SECOND, true)).await.unwrap();
        assert_eq!(orders().await, 1);
        undo(&cx, &team.owner, &audit_event_id).await.unwrap();
        assert_eq!(daily(cx.db.read(), SECOND).await.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn an_ai_asks_before_it_looks_daily_at_podnests_own_server_or_stops_looking() {
    both(|db| async move {
        let (cx, team) = install(db).await;
        found(&cx, &report()).await;
        let tx = cx.db.begin_write().await.unwrap();
        save(&tx, LOCAL_SERVER, &report()).await.unwrap();
        tx.commit().await.unwrap();
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        let Outcome::Waiting { change, .. } =
            run(&cx, &ai, daily_look(LOCAL_SERVER, true)).await.unwrap()
        else {
            panic!("an AI switched it on alone")
        };
        assert!(change.warnings.iter().any(|one| one.contains("full rights")), "{change:?}");
        let on = run(&cx, &ai, daily_look(SECOND, true)).await.unwrap();
        assert!(matches!(on, Outcome::Done { .. }));
        let off = run(&cx, &ai, daily_look(SECOND, false)).await.unwrap();
        assert!(matches!(off, Outcome::Waiting { .. }));
    })
    .await;
}

#[test]
fn only_an_update_that_stays_gets_old() {
    let waits = |name: &str, from: &str, security| Update {
        name: name.into(),
        from: from.into(),
        to: "9".into(),
        security,
        docker: false,
    };
    let at = |at, waiting: Vec<Update>| {
        let updates = Updates { known: true, waiting, ..Default::default() };
        Report { at, updates, ..report() }
    };
    let mut daily = Daily::default();
    daily.take(&at(1, vec![waits("libc6", "1", true), waits("vim", "1", false)]));
    daily.take(&at(5, vec![waits("libc6", "1", true), waits("openssl", "3", true)]));
    assert_eq!((daily.since(1), daily.since(5)), (vec!["libc6"], vec!["libc6", "openssl"]));
    // The server could not say it.
    daily.take(&Report { at: 6, ..report() });
    assert_eq!(daily.since(1), ["libc6"]);
    // It was updated, and the next version waits already.
    daily.take(&at(7, vec![waits("libc6", "2", true)]));
    assert!(daily.since(6).is_empty() && daily.since(7) == ["libc6"]);
    daily.take(&at(8, vec![]));
    assert_eq!(daily, Daily::default());
}
