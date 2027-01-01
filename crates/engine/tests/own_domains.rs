//! Other names for Podnest itself: whether they lead here, and the request to the server. They need
//! Docker.

mod world;

use podnest_actions::{
    LOCAL_SERVER,
    areas::{
        domains::CreateDomain,
        system::{ChangeOwnDomains, OwnDomains, remember_dashboard},
    },
};
use podnest_db::{
    entities::{jobs, users},
    kinds::JobState,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel, QueryOrder},
    values::Sealed,
};
use podnest_engine::{
    domains::{Dns, Outside, own::check},
    sites,
    tunnel::addresses,
};
use serde_json::Value;
use world::{Names, World, run};

const SERVER: &str = "203.0.113.7";

async fn world() -> (World, Names) {
    let mut world = World::new().await;
    let (names, address) = Names::start().await;
    names.leads("deploy.test", &[SERVER]);
    world.config.dashboard_domain = Some("deploy.test".into());
    let (port, secure_port) = (world.caddy_at(80).port(), world.caddy_at(443).port());
    let dns = Dns::only(address);
    world.see(Outside { dns, port, secure_port, anywhere: true, ..Outside::default() });
    world.engine.apply_routes("srv_local").await.unwrap();
    (world, names)
}

fn wanted() -> OwnDomains {
    OwnDomains::read("panel.new.test", "apps.new.test").unwrap()
}

fn file(world: &World, name: &str) -> Option<String> {
    std::fs::read_to_string(world.config.engine_socket.with_file_name(name)).ok()
}

/// The whole way: the action, the job, and what the server and `web` find.
async fn change(world: &World) -> (JobState, Option<String>) {
    change_from(world, "deploy.test").await
}

async fn change_from(world: &World, dashboard: &str) -> (JobState, Option<String>) {
    let from = OwnDomains::read(dashboard, "apps.test").unwrap();
    world.act(ChangeOwnDomains { to: wanted(), from }).await;
    world.finish().await;
    let job = jobs::Entity::find().order_by_desc(jobs::Column::Id);
    let job = job.one(world.cx.db.read()).await.unwrap().unwrap();
    (job.state, job.error)
}

#[test]
fn names_are_checked_and_then_the_server_is_asked() {
    run(async {
        let (world, names) = world().await;
        let tx = world.cx.db.begin_write().await.unwrap();
        let owner = users::Entity::find_by_id(&world.team.owner.id).one(&*tx).await.unwrap();
        let mut owner = owner.unwrap().into_active_model();
        owner.password_hash = Set(Some(Sealed::from("a hash".to_owned())));
        owner.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let found = check(&world.engine, &wanted()).await.unwrap();
        assert_eq!((&*found[0].name, &*found[1].name), ("panel.new.test", "*.apps.new.test"));
        for name in &found {
            assert!(!name.ok, "{name:?}");
            assert_eq!((name.kind.as_deref(), name.value.as_deref()), (Some("A"), Some(SERVER)));
            let problem = name.problem.as_deref().unwrap();
            assert!(
                problem.contains(&name.name) && !problem.contains("podnest-check"),
                "{problem}"
            );
        }

        // Nobody looked before asking. The server hears nothing, and the page says why.
        let (state, error) = change(&world).await;
        assert_eq!(state, JobState::Failed);
        assert!(error.unwrap().starts_with("Nothing was changed. panel.new.test"));
        assert_eq!(file(&world, "domains-request"), None);
        let status: Value =
            serde_json::from_str(&file(&world, "domains-status.json").unwrap()).unwrap();
        assert_eq!(
            (&status["state"], &status["tried"]),
            (&"failed".into(), &"panel.new.test".into())
        );

        names.leads("panel.new.test", &[SERVER]);
        names.leads("podnest-check.apps.new.test", &["198.51.100.9"]);
        let found = check(&world.engine, &wanted()).await.unwrap();
        assert!(found[0].ok && !found[1].ok, "{found:?}");
        assert!(found[1].problem.as_deref().unwrap().contains("198.51.100.9"), "{found:?}");

        names.leads("podnest-check.apps.new.test", &[SERVER]);
        // Asked for before another change, and approved after it.
        let (state, error) = change_from(&world, "before.test").await;
        assert_eq!(state, JobState::Failed);
        assert!(error.unwrap().contains("Ask again"));
        assert_eq!(file(&world, "domains-request"), None);
        assert_eq!(change(&world).await, (JobState::Done, None));
        assert_eq!(file(&world, "domains-request").unwrap(), "panel.new.test\napps.new.test\n");
        assert_eq!(file(&world, ".domains-request"), None);
    });
}

#[test]
fn no_app_answers_at_an_earlier_name_of_the_dashboard() {
    run(async {
        let (world, _names) = world().await;
        let app = world.app("panel").await;
        app.push_text("panel");
        app.deploy().await;
        app.domain("own.test").await;
        app.domain("former.test").await;
        let hosts = async || {
            let sites = sites::of(&world.engine, LOCAL_SERVER).await.unwrap();
            sites.into_iter().map(|site| site.host).collect::<Vec<_>>()
        };
        for host in ["own.test", "former.test", "panel.apps.test", "deploy.test"] {
            assert!(hosts().await.contains(&host.to_owned()), "{host}");
        }
        for host in ["former.test", "panel.apps.test", "deploy.test"] {
            remember_dashboard(&world.cx.db, host).await.unwrap();
        }
        let hosts = hosts().await;
        assert!(hosts.contains(&"own.test".to_owned()), "{hosts:?}");
        assert!(hosts.contains(&"deploy.test".to_owned()), "{hosts:?}");
        for host in ["former.test", "panel.apps.test"] {
            assert!(!hosts.contains(&host.to_owned()), "{host} is in {hosts:?}");
        }
    });
}

#[test]
fn the_records_in_the_way_of_a_tunnel_are_found() {
    run(async {
        let (world, names) = world().await;
        names.leads("podnest-check.apps.test", &["198.51.100.4"]);
        let app = world.app("shop").await;
        world.act(CreateDomain::new(&app.id, "shop.test")).await;
        world.act(CreateDomain::new(&app.id, "new.test")).await;
        names.leads("shop.test", &[SERVER, "2001:db8::7"]);

        let found = addresses::find(&world.engine).await.unwrap();
        let found: Vec<_> =
            found.iter().map(|one| (&*one.host, one.leads_to.join(" "), one.known)).collect();
        let all = [
            ("deploy.test", SERVER.to_owned(), true),
            ("*.apps.test", "198.51.100.4".to_owned(), true),
            ("new.test", String::new(), true),
            ("shop.test", format!("{SERVER} 2001:db8::7"), true),
        ];
        assert_eq!(found, all);
    });
}
