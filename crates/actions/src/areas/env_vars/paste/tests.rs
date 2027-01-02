use podnest_db::testing::both;

use super::*;
use crate::{
    areas::env_vars::{
        ChangeEnvVar, CreateEnvVar, FromStore,
        tests::{Shop, done},
    },
    preview, run, undo,
};

fn paste(shop: &Shop, vars: &[(&str, &str)], replace: bool) -> PasteEnvVars {
    let vars = vars.iter().map(|(name, value)| ((*name).to_owned(), Secret::from(*value)));
    PasteEnvVars { replace, ..PasteEnvVars::new(ScopeType::Service, &shop.app, vars) }
}

/// Each name with its value and whether it is secret and for the build.
async fn all(shop: &Shop) -> Vec<(String, String, bool, bool)> {
    let rows = env_vars::Entity::find().order_by_asc(env_vars::Column::Name);
    let rows = rows.all(shop.db.read()).await.unwrap();
    let one = |row: env_vars::Model| {
        let value = open(&shop.cx, &row).unwrap();
        let value = value.map_or_else(|| "elsewhere".into(), |value| value.expose().to_owned());
        (row.name, value, row.secret, row.build_time)
    };
    rows.into_iter().map(one).collect()
}

fn var(name: &str, value: &str, secret: bool, build: bool) -> (String, String, bool, bool) {
    (name.into(), value.into(), secret, build)
}

#[tokio::test]
async fn an_updated_file_replaces_the_old_one_and_goes_back_in_one_step() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let mut old = CreateEnvVar::new(ScopeType::Service, &shop.app, "B", "old".into());
        (old.secret, old.build_time) = (false, false);
        let id = shop.go(old).await.0.id;
        let before = all(&shop).await;
        let new = [("A", "1"), ("B", "2"), ("C", "3")];

        // Nothing is saved before the choice.
        let (code, message) = shop.refused(&shop.team.owner, paste(&shop, &new, false)).await;
        assert_eq!(code, "conflict");
        assert!(message.starts_with("B is already set here."), "{message}");
        assert_eq!(all(&shop).await, before);

        let look = preview(&shop.cx, &shop.team.owner, paste(&shop, &new, true)).await.unwrap();
        assert_eq!(look.after["new"], json!(["A", "C"]));
        assert_eq!(look.after["replaced"], json!(["B"]));
        let (_, event) = shop.go(paste(&shop, &new, true)).await;
        let after =
            [var("A", "1", true, true), var("B", "2", true, false), var("C", "3", true, true)];
        assert_eq!(all(&shop).await, after);
        assert_eq!(shop.var(&id).await.name, "B");

        let (_, back) = done(undo(&shop.cx, &shop.team.owner, &event).await);
        assert_eq!(all(&shop).await, before);
        done(undo(&shop.cx, &shop.team.owner, &back).await);
        assert_eq!(all(&shop).await, after);
    })
    .await;
}

#[tokio::test]
async fn a_newer_change_is_in_the_way_of_going_back() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let (_, event) = shop.go(paste(&shop, &[("A", "1"), ("B", "2")], false)).await;
        let rows = env_vars::Entity::find().all(shop.db.read()).await.unwrap();
        let change = ChangeEnvVar { value: Some("newer".into()), ..ChangeEnvVar::new(&rows[0].id) };
        shop.go(change).await;
        let error = undo(&shop.cx, &shop.team.owner, &event).await.err().unwrap();
        assert_eq!(error.code(), "conflict");
        assert_eq!(all(&shop).await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn one_wrong_line_saves_nothing() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let owner = &shop.team.owner;
        let zero = [("A", "1"), ("B", "a\0b")];
        for bad in [&[][..], &zero, &[("A", "1"), ("2B", "2")], &[("A", "1"), ("A", "2")]] {
            assert_eq!(shop.refused(owner, paste(&shop, bad, true)).await.0, "invalid");
        }
        assert_eq!(all(&shop).await, []);
    })
    .await;
}

#[tokio::test]
async fn a_value_from_elsewhere_stays_connected() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let store = FromStore { connection_id: shop.vault.clone(), path: "a#b".into() };
        let store = CreateEnvVar::from_store(ScopeType::Service, &shop.app, "KEY", store);
        shop.go(store).await;
        let owner = &shop.team.owner;
        assert_eq!(shop.refused(owner, paste(&shop, &[("KEY", "1")], true)).await.0, "conflict");
        let new = [("KEY", "1"), ("A", "2")];
        let look = preview(&shop.cx, owner, paste(&shop, &new, true)).await.unwrap();
        assert!(look.warnings[0].ends_with("elsewhere: KEY."), "{:?}", look.warnings);
        shop.go(paste(&shop, &new, true)).await;
        let names = [var("A", "2", true, true), var("KEY", "elsewhere", true, true)];
        assert_eq!(all(&shop).await, names);
    })
    .await;
}

#[tokio::test]
async fn replacing_takes_the_right_to_change() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        let member = &shop.team.member;
        shop.grant(member, None, &["services.read", "env_vars.create"]).await;
        run(&shop.cx, member, paste(&shop, &[("A", "1")], false)).await.unwrap();
        assert_eq!(shop.refused(member, paste(&shop, &[("A", "2")], true)).await.0, "forbidden");
        run(&shop.cx, member, paste(&shop, &[("B", "2")], true)).await.unwrap();
        shop.grant(member, None, &["services.read", "env_vars.create", "env_vars.update"]).await;
        run(&shop.cx, member, paste(&shop, &[("A", "2")], true)).await.unwrap();
    })
    .await;
}

/// The audit log and a plan never hold a value.
#[tokio::test]
async fn no_value_is_shown() {
    both(|db| async move {
        let shop = Shop::new(db).await;
        shop.go(paste(&shop, &[("A", "s3cr3t-one")], false)).await;
        shop.go(paste(&shop, &[("A", "s3cr3t-two"), ("B", "s3cr3t-three")], true)).await;
        let rows = podnest_db::entities::audit_events::Entity::find();
        let rows = rows.all(shop.db.read()).await.unwrap();
        assert!(rows.len() > 2);
        assert!(!format!("{rows:?}").contains("s3cr3t"));
    })
    .await;
}
