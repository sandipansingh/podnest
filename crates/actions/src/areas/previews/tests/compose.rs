//! Previews of Compose projects.

use podnest_db::{sea_orm::ActiveModelTrait, values::Json};

use super::*;
use crate::areas::{
    compose::{StopCompose, count_version},
    services::BaseImage,
};

impl Shop {
    /// A project from Git that has everything only one project may have.
    async fn compose(db: podnest_db::Db) -> Self {
        let mut stack = Stack::new("");
        stack.path = Some("deploy/compose.yaml".into());
        stack.web = vec![Web::new("web", 80), Web::new("admin", 81)];
        stack.web.push(Web { host: Some("shop.example.com".into()), ..Web::new("web", 80) });
        let shop = Self::of(db, "gitea", Some(stack)).await;
        let mut settings = shop.stack_of(&shop.app).await;
        settings.open_ports = true;
        settings.server_folders = vec!["/mnt/films".into()];
        settings.swarm = true;
        settings.stopped = true;
        settings.restarted_at = Some(5);
        settings.registries = vec!["con_registry".into()];
        let (connection_id, image) = ("con_registry".into(), "registry.test/base".into());
        settings.base_images = vec![BaseImage { connection_id, image }];
        settings.total_memory_mb = Some(300);
        shop.save(&settings).await;
        shop
    }

    /// The settings of the project itself, as `engine` and the owner of the install save them.
    async fn save(&self, settings: &StackSettings) {
        let tx = self.cx.db.begin_write().await.unwrap();
        let row = services::ActiveModel {
            id: Set(self.app.clone()),
            settings: Set(Json(settings.to_json())),
            ..Default::default()
        };
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn stack_of(&self, id: &str) -> StackSettings {
        let row = services::Entity::find_by_id(id).one(self.cx.db.read()).await;
        StackSettings::read(&row.unwrap().unwrap().settings.0).unwrap()
    }
}

#[tokio::test]
async fn a_project_gets_a_copy_without_what_only_one_can_have() {
    both(|db| async move {
        let shop = Shop::compose(db).await;
        shop.env(ScopeType::Service, &shop.app, "KEY", "of the project").await;
        assert_eq!(shop.hear(&pull(ONE)).await, 1);
        let (_, details, copy) = shop.one().await;
        assert_eq!((copy.kind, &*copy.slug), (ServiceKind::Compose, "web-pr-12"));
        let settings = shop.stack_of(&copy.id).await;
        assert!(!settings.open_ports && !settings.swarm && !settings.stopped);
        assert_eq!(settings.server_folders, [""; 0]);
        assert_eq!((&settings.sealed, settings.restarted_at), (&None, None));
        assert_eq!(settings.path.as_deref(), Some("deploy/compose.yaml"));
        // The domain stays with the original.
        assert_eq!(settings.web, [Web::new("web", 80), Web::new("admin", 81)]);
        // Its code is as trusted as the project itself.
        assert_eq!((settings.registries.len(), settings.base_images.len()), (1, 1));
        assert_eq!(settings.total_memory_mb, Some(300));
        let source = SourceSpec::find(shop.cx.db.read(), &copy.id).await.unwrap().unwrap();
        assert_eq!(source.branch.as_deref(), Some("search"));
        assert_eq!(shop.waiting("git.push").await[0]["service_id"], json!(copy.id));

        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        assert!(shop.env_of(&deploy).await.contains(&("KEY".into(), "of the project".into())));
        let named = |name: &str, address: &str| Page { name: name.into(), address: address.into() };
        assert_eq!(
            pages(&copy, None, "apps.test").unwrap(),
            [named("web", "web-pr-12.apps.test"), named("admin", "web-pr-12--admin.apps.test")]
        );

        // A push takes over what is new in the project, and still none of the rest.
        shop.act(StopCompose { id: copy.id.clone() }).await;
        let mut settings = shop.stack_of(&shop.app).await;
        settings.path = Some("other.yaml".into());
        shop.save(&settings).await;
        shop.hear(&pull(TWO)).await;
        let settings = shop.stack_of(&details.copy_id).await;
        assert_eq!(settings.path.as_deref(), Some("other.yaml"));
        assert!(settings.server_folders.is_empty() && !settings.open_ports && !settings.swarm);
        assert!(settings.stopped, "the push itself starts it again, when it is ready");
    })
    .await;
}

#[tokio::test]
async fn a_project_from_a_fork_gets_no_secrets_and_no_private_images() {
    both(|db| async move {
        let shop = Shop::compose(db).await;
        shop.env(ScopeType::Service, &shop.app, "KEY", "hunter2").await;
        shop.env(ScopeType::Team, &shop.team.id, "OF_TEAM", "hunter2").await;
        shop.hear(&fork(ONE)).await;
        let (row, _, copy) = shop.one().await;
        assert!(shop.deploys().await.is_empty() && shop.waiting("git.push").await.is_empty());
        let settings = shop.stack_of(&copy.id).await;
        assert!(settings.registries.is_empty() && settings.base_images.is_empty());
        run(&shop.cx, &shop.team.owner, CreateDeploy::new(&copy.id, None)).await.unwrap_err();

        shop.act(approve(&row.id, ONE)).await;
        let [deploy] = shop.deploys().await.try_into().unwrap();
        assert_eq!(shop.env_of(&deploy.id).await, pairs(&[(NUMBER, "12")]));
        assert!(!deploy.settings.0.to_string().contains("con_registry"));

        // Later pushes bring neither back.
        shop.hear(&fork(TWO)).await;
        let settings = shop.stack_of(&copy.id).await;
        assert!(settings.registries.is_empty() && settings.base_images.is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_running_copy_counts_with_what_it_uses() {
    both(|db| async move {
        let shop = Shop::compose(db).await;
        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.2;
        // Its own file asks for more than the one of the project.
        let deploy = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let mut own = shop.stack_of(&copy.id).await;
        own.total_memory_mb = Some(900);
        let tx = shop.cx.db.begin_write().await.unwrap();
        count_version(&tx, &copy.id, &own).await.unwrap();
        let live = services::ActiveModel {
            id: Set(copy.id.clone()),
            live_deploy_id: Set(Some(deploy)),
            ..Default::default()
        };
        live.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        shop.hear(&pull(TWO)).await;
        assert_eq!(shop.stack_of(&copy.id).await.total_memory_mb, Some(900));
    })
    .await;
}

#[tokio::test]
async fn a_project_that_was_pasted_in_has_no_previews() {
    both(|db| async move {
        let shop = Shop::compose(db).await;
        let environment =
            Found::find(shop.cx.db.read(), &shop.app).await.unwrap().place.environment;
        let file = "services: { web: { image: nginx } }";
        let pasted = CreateCompose::new(&environment.id, "Pasted", Stack::new(file));
        let id = shop.act(pasted).await.id;
        let on = SetPreviews::of_pulls(id, true);
        let error = run(&shop.cx, &shop.team.owner, on).await.unwrap_err().public_message();
        assert!(error.contains("from a Git repository"), "{error}");
    })
    .await;
}
