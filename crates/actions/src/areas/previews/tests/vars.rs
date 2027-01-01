use podnest_core::Error;
use podnest_db::sea_orm::QueryOrder;

use super::*;
use crate::undo;

fn var(name: &str, value: &str) -> WantedVar {
    let value = Some(VarValue(value.into()));
    WantedVar { name: name.into(), value, secret: false, build_time: true }
}

impl Shop {
    async fn set_vars(&self, vars: Vec<WantedVar>) -> Result<Outcome<crate::Ref>> {
        let action = SetPreviewVars { service_id: self.app.clone(), vars };
        run(&self.cx, &self.team.owner, action).await
    }

    /// What the next deploy of this service gets, once `engine` has begun it.
    async fn filled(&self, id: &str, url: Option<&str>) -> Vec<(String, String)> {
        let deploy = self.act(CreateDeploy::new(id, None)).await.id;
        let db = self.cx.db.read();
        let deploy = deploys::Entity::find_by_id(deploy).one(db).await.unwrap().unwrap();
        let mut env = open_env(&self.cx, &deploy).unwrap();
        let found = Found::find(db, id).await.unwrap();
        fill_vars(db, &found, &mut env, url).await.unwrap();
        env.into_iter().map(|(name, var)| (name, var.value.expose().to_owned())).collect()
    }
}

#[tokio::test]
async fn a_preview_has_its_own_address_in_the_env_vars() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.env(ScopeType::Service, &shop.app, "APP_URL", "https://shop.com").await;
        shop.env(ScopeType::Service, &shop.app, "TEXT", "${PODNEST_URL}").await;
        let api = "https://api-pr-${PODNEST_PULL_REQUEST}.apps.test/?from=${PODNEST_URL}";
        shop.set_vars(vec![var("APP_URL", "${PODNEST_URL}"), var("API", api)]).await.unwrap();

        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.2;
        let url = "https://web-pr-12.apps.test";
        let expected = pairs(&[
            ("API", "https://api-pr-12.apps.test/?from=https://web-pr-12.apps.test"),
            ("APP_URL", url),
            (NUMBER, "12"),
            // This one is the app's own. Nobody asked to change it.
            ("TEXT", "${PODNEST_URL}"),
        ]);
        assert_eq!(shop.filled(&copy.id, Some(url)).await, expected);

        // The app keeps its own, and never gets what is only for previews.
        let own = pairs(&[("APP_URL", "https://shop.com"), ("TEXT", "${PODNEST_URL}")]);
        assert_eq!(shop.filled(&shop.app, Some("https://shop.com")).await, own);

        // What is set on the preview itself wins.
        shop.env(ScopeType::Service, &copy.id, "APP_URL", "mine").await;
        // Taken away, the app's own counts again with the next push.
        shop.set_vars(vec![var("APP_URL", "other")]).await.unwrap();
        shop.hear(&pull(TWO)).await;
        let expected = pairs(&[("APP_URL", "mine"), (NUMBER, "12"), ("TEXT", "${PODNEST_URL}")]);
        assert_eq!(shop.filled(&copy.id, None).await, expected);
    })
    .await;
}

#[tokio::test]
async fn the_address_stands_beside_other_env_vars() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set_vars(vec![
            var("ROOM", "r${PODNEST_PULL_REQUEST}"),
            var("AT", "${PODNEST_URL}/${{ROOM}}"),
        ])
        .await
        .unwrap();
        shop.hear(&pull(ONE)).await;
        let copy = shop.one().await.2;
        let id = shop.act(CreateDeploy::new(&copy.id, None)).await.id;
        let db = shop.cx.db.read();
        let deploy = deploys::Entity::find_by_id(id).one(db).await.unwrap().unwrap();
        let mut env = open_env(&shop.cx, &deploy).unwrap();
        let found = Found::find(db, &copy.id).await.unwrap();
        fill_vars(db, &found, &mut env, Some("https://web-pr-12.apps.test")).await.unwrap();
        crate::areas::env_vars::fill_others(&mut env).unwrap();
        assert_eq!(env["AT"].value.expose(), "https://web-pr-12.apps.test/r12");
    })
    .await;
}

#[tokio::test]
async fn a_fork_gets_none_of_them() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.set_vars(vec![var("KEY", "hunter2")]).await.unwrap();
        shop.hear(&fork(ONE)).await;
        let (row, _, copy) = shop.one().await;
        shop.act(approve(&row.id, ONE)).await;
        let [deploy] = shop.deploys().await.try_into().unwrap();
        assert_eq!(deploy.service_id, copy.id);
        assert_eq!(shop.env_of(&deploy.id).await, pairs(&[(NUMBER, "12")]));
    })
    .await;
}

#[tokio::test]
async fn they_are_sealed_and_can_be_taken_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let secret = || WantedVar { secret: true, ..var("KEY", "hunter2") };
        shop.set_vars(vec![secret(), var("B", "b")]).await.unwrap();
        let rows = settings::Entity::find().order_by_asc(settings::Column::Id);
        let rows = rows.all(shop.cx.db.read()).await.unwrap();
        let text = format!("{rows:?}");
        assert!(text.contains("previews_vars:") && !text.contains("hunter2"), "{text}");

        // Without a value, the saved one stays.
        let kept = WantedVar { value: None, ..secret() };
        let Outcome::Done { audit_event_id, .. } = shop.set_vars(vec![kept]).await.unwrap() else {
            panic!("it waits for approval")
        };
        let now = || async {
            let all = preview_vars(&shop.cx, shop.cx.db.read(), &shop.app).await.unwrap();
            let all = all.into_iter().map(|var| (var.name, var.value.expose().to_owned()));
            all.collect::<Vec<_>>()
        };
        assert_eq!(now().await, pairs(&[("KEY", "hunter2")]));
        undo(&shop.cx, &shop.team.owner, &audit_event_id).await.unwrap();
        assert_eq!(now().await, pairs(&[("B", "b"), ("KEY", "hunter2")]));

        for (wrong, field) in [
            (vec![WantedVar { value: None, ..var("KEY", "") }], "value"),
            (vec![WantedVar { value: None, ..var("NEW", "") }], "value"),
            (vec![var("A", "1"), var("A", "2")], "vars"),
            (vec![var("1 A", "1")], "name"),
        ] {
            let error = shop.set_vars(wrong).await.unwrap_err();
            assert!(matches!(&error, Error::Invalid { field: f, .. } if f == field), "{error:?}");
        }
        let action = SetPreviewVars { service_id: shop.app.clone(), vars: Vec::new() };
        let refused = run(&shop.cx, &shop.team.member, action).await.unwrap_err();
        assert_eq!(refused.code(), "forbidden");
    })
    .await;
}
