use podnest_db::testing::both;

use super::*;
use crate::{
    areas::{
        env_vars::{
            CreateEnvVar, open,
            tests::{Shop, done},
        },
        projects::CreateProject,
    },
    run, undo,
};

fn share(id: &str, scope_type: ScopeType, scope_id: &str) -> ShareEnvVar {
    ShareEnvVar { id: id.into(), scope_type, scope_id: scope_id.into() }
}

#[tokio::test]
async fn an_env_var_goes_to_the_whole_project_and_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = |name: &str| CreateEnvVar::new(ScopeType::Service, &shop.app, name, "s3".into());
        let id = shop.go(new("KEY")).await.0.id;
        let (_, event) = shop.go(share(&id, ScopeType::Project, &shop.project)).await;
        let var = shop.var(&id).await;
        assert_eq!((var.scope_type, &var.scope_id), (ScopeType::Project, &shop.project));
        assert!(var.secret);
        assert_eq!(open(&shop.cx, &var).unwrap().unwrap().expose(), "s3");

        // The project has this name now.
        let owner = &shop.team.owner;
        let second = shop.go(new("KEY")).await.0.id;
        let again = share(&second, ScopeType::Project, &shop.project);
        assert_eq!(shop.refused(owner, again).await.0, "conflict");
        // And so does the app, so it cannot go back either.
        assert_eq!(undo(&shop.cx, owner, &event).await.err().unwrap().code(), "conflict");
        shop.go(crate::areas::env_vars::DeleteEnvVar { id: second }).await;
        done(undo(&shop.cx, owner, &event).await);
        assert_eq!(shop.var(&id).await.scope_id, shop.app);
    })
    .await;
}

#[tokio::test]
async fn it_goes_to_no_other_project() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = CreateEnvVar::new(ScopeType::Service, &shop.app, "KEY", "s3".into());
        let id = shop.go(new).await.0.id;
        let other = shop.go(CreateProject::new(&shop.team.id, "Other")).await.0.id;
        let owner = &shop.team.owner;
        for (scope, place) in [(ScopeType::Project, &other), (ScopeType::Service, &shop.app)] {
            assert_eq!(shop.refused(owner, share(&id, scope, place)).await.0, "conflict");
        }
        assert_eq!(shop.var(&id).await.scope_id, shop.app);
    })
    .await;
}

#[tokio::test]
async fn it_takes_the_right_to_create_one_there() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = CreateEnvVar::new(ScopeType::Service, &shop.app, "KEY", "s3".into());
        let id = shop.go(new).await.0.id;
        let member = &shop.team.member;
        shop.grant(member, Some(&shop.project), &["env_vars.create", "env_vars.delete"]).await;
        let to_team = share(&id, ScopeType::Team, &shop.team.id);
        assert_eq!(shop.refused(member, to_team).await.0, "forbidden");
        let to_project = share(&id, ScopeType::Project, &shop.project);
        run(&shop.cx, member, to_project).await.unwrap();
    })
    .await;
}
