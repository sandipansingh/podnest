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
fn an_ai_asks_before_it_deletes_a_key() {
    let registry = Registry::collect();
    let risk = |name: &str| registry.entries().find(|entry| entry.name == name).unwrap().risk;
    assert_eq!(risk("api_keys.delete"), Risk::Risky);
    assert_eq!(risk("api_keys.delete_own"), Risk::Risky);
}
