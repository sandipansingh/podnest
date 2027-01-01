use super::*;
use crate::areas::backups::calls::call_url;

const ONE: &str = "https://hc-ping.com/first-token";
const TWO: &str = "https://hc-ping.com/second-token";

impl Shop {
    async fn called(&self, plan: &str) -> Option<String> {
        let url = call_url(self.cx.db.read(), &self.cx.secrets, plan).await.unwrap();
        url.map(|url| url.expose().to_owned())
    }

    fn call(&self, plan: &str, url: &str) -> ChangePlan {
        let edit = PlanEdit { call_url: Some(Secret::from(url)), ..Default::default() };
        ChangePlan { id: plan.to_owned(), edit }
    }
}

#[tokio::test]
async fn a_plan_keeps_its_address_secret_and_undo_brings_it_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let new = shop.new_plan("0 3 * * *", None).calling(Some(Secret::from(ONE)));
        let plan = shop.run(new).await.0.id;
        assert_eq!(shop.called(&plan).await.as_deref(), Some(ONE));
        assert!(plans_that_call(shop.cx.db.read()).await.unwrap().contains(&plan));

        let look = crate::preview(&shop.cx, &shop.team.admin, shop.call(&plan, TWO)).await.unwrap();
        let (_, changed) = shop.run(shop.call(&plan, TWO)).await;
        let edit = PlanEdit { keep_count: Some(3), ..Default::default() };
        let (_, other) = shop.run(ChangePlan { id: plan.clone(), edit }).await;
        assert_eq!(shop.called(&plan).await.as_deref(), Some(TWO), "another change leaves it");

        // Nobody finds it in the history or in the tables.
        let events = audit_events::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let settings = settings::Entity::find().all(shop.cx.db.read()).await.unwrap();
        let text = format!("{look:?} {events:?} {settings:?}");
        assert!(!text.contains("token"), "{text}");

        shop.undo(&other).await;
        shop.undo(&changed).await;
        assert_eq!(shop.called(&plan).await.as_deref(), Some(ONE));

        let (_, deleted) = shop.run(DeletePlan { id: plan.clone() }).await;
        assert_eq!(shop.called(&plan).await, None);
        shop.undo(&deleted).await;
        assert_eq!(shop.called(&plan).await.as_deref(), Some(ONE));

        let (_, taken) = shop.run(shop.call(&plan, "")).await;
        assert_eq!(shop.called(&plan).await, None);
        shop.undo(&taken).await;
        assert_eq!(shop.called(&plan).await.as_deref(), Some(ONE));
    })
    .await;
}

#[tokio::test]
async fn an_address_must_lead_outside() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let plan = shop.plan().await;
        for wrong in
            ["hc-ping.com", "ftp://example.com", "http://169.254.169.254/latest", "https://"]
        {
            assert_eq!(field(shop.fails(shop.call(&plan, wrong)).await), "call_url", "{wrong}");
        }
        assert_eq!(shop.called(&plan).await, None);
    })
    .await;
}
