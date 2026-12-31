//! Which values are hidden in the log of a container. These need Docker.

mod world;

use podnest_actions::LOCAL_SERVER;
use podnest_db::testing::both;
use podnest_engine::hide::of_container;
use world::{World, run};

#[test]
fn each_version_hides_the_values_it_was_started_with() {
    run(both(|db| async move {
        let world = World::on(db).await;
        let app = world.app("shop").await;
        app.env("API_KEY", "the-first-key").await;
        app.push_text("one");
        let one = app.deploy().await;
        app.change_env("API_KEY", "the-second-key").await;
        let two = app.deploy().await;
        let host = world.engine.host(LOCAL_SERVER).await.unwrap();
        for (deploy, line) in [(&one, "*** the-second-key"), (&two, "the-first-key ***")] {
            let state = host.state(&deploy.id).await.unwrap().unwrap();
            let hidden = of_container(&world.cx, &state.labels).await.unwrap();
            assert_eq!(hidden.hide("the-first-key the-second-key"), line);
        }
        // Without a deploy, such as in a Compose project: what the service has now.
        let service = [("dev.podnest.service".to_owned(), app.id.clone())].into();
        let hidden = of_container(&world.cx, &service).await.unwrap();
        assert_eq!(hidden.hide("the-first-key the-second-key"), "the-first-key ***");
        // Rather no log than one with secrets in it.
        let gone = [("dev.podnest.deploy".to_owned(), "dep_gone".to_owned())].into();
        assert!(of_container(&world.cx, &gone).await.is_err());
    }));
}
