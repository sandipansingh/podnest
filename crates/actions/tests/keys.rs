use podnest_actions::{
    Actor, ActorKind, Registry, Risk, areas::keys::CreateApiKey, run, testing::Team,
};
use podnest_db::{entities::api_keys, sea_orm::EntityTrait, testing::both};

/// The routes ask this too. Here it holds for a route that forgets it.
#[tokio::test]
async fn only_the_person_themselves_makes_their_key() {
    both(|db| async move {
        let (cx, team) = Team::new(db.clone()).await;
        let new = || {
            let all = vec!["*".to_owned()];
            CreateApiKey::new(&team.id, &team.owner.id, "CI", all, "hash".into())
        };
        let mcp = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        for actor in [&team.key, &mcp, &team.admin] {
            assert_eq!(run(&cx, actor, new()).await.unwrap_err().code(), "forbidden");
        }
        assert_eq!(api_keys::Entity::find().all(db.read()).await.unwrap().len(), 1);
        run(&cx, &team.owner, new()).await.unwrap();
    })
    .await;
}

#[test]
fn everything_about_keys_is_risky() {
    let registry = Registry::collect();
    let keys: Vec<_> =
        registry.entries().filter(|entry| entry.name.starts_with("api_keys.")).collect();
    assert_eq!(keys.len(), 5);
    assert!(keys.iter().all(|entry| entry.risk == Risk::Risky));
}
