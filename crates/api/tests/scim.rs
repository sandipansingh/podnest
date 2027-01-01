//! A stand-in for a company's login provider, which sends what Okta and Entra ID send.

mod common;

use axum::{body::Body, http::Request};
use common::{Reply, Web};
use podnest_actions::{Actor, ROLE_ADMIN, ROLE_MEMBER, ROLE_OWNER, testing::Team};
use podnest_db::{
    Db,
    entities::{
        api_keys, audit_events, invites, members, scim_tokens, scim_users, sessions, users,
    },
    sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

struct Provider<'a> {
    web: &'a Web,
    token: String,
}

impl<'a> Provider<'a> {
    async fn new(web: &'a Web, team: &Team) -> Self {
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id });
        let made = web.call(&owner, "POST /scim-tokens", new).await.is(200);
        Self { web, token: made["token"].as_str().unwrap().to_owned() }
    }

    async fn call(&self, line: &str, body: Value) -> Reply {
        let (method, path) = line.split_once(' ').unwrap();
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1/scim/v2{}", path.replace(' ', "%20").replace('"', "%22")))
            .header("host", "deploy.example.com")
            .header("content-type", "application/scim+json; charset=utf-8")
            .header("authorization", format!("Bearer {}", self.token));
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        self.web.send(request.body(body).unwrap()).await
    }

    async fn get(&self, path: &str) -> Value {
        self.call(&format!("GET {path}"), Value::Null).await.is(200)
    }

    async fn add(&self, name: &str) -> String {
        let made = self.call("POST /Users", person(name)).await.is(201);
        made["id"].as_str().unwrap().to_owned()
    }

    async fn add_group(&self, name: &str, people: &[&str]) -> String {
        let people: Vec<_> = people.iter().map(|id| json!({ "value": id })).collect();
        let made = self.call("POST /Groups", json!({ "displayName": name, "members": people }));
        made.await.is(201)["id"].as_str().unwrap().to_owned()
    }

    async fn patch(&self, path: &str, operations: Value) -> Reply {
        let schemas = ["urn:ietf:params:scim:api:messages:2.0:PatchOp"];
        let body = json!({ "schemas": schemas, "Operations": operations });
        self.call(&format!("PATCH {path}"), body).await
    }

    async fn set_active(&self, id: &str, active: bool) -> Reply {
        let change = json!([{ "op": "replace", "value": { "active": active } }]);
        self.patch(&format!("/Users/{id}"), change).await
    }
}

fn person(name: &str) -> Value {
    json!({
        "schemas": [
            "urn:ietf:params:scim:schemas:core:2.0:User",
            "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User"
        ],
        "userName": format!("{name}@corp.example"),
        "externalId": format!("ext-{name}"),
        "name": { "givenName": name, "familyName": "Jones" },
        "emails": [
            { "value": format!("{name}@home.example"), "type": "home" },
            { "value": format!("{name}@corp.example"), "type": "work", "primary": true }
        ],
        "active": true,
        "password": "hunter2-hunter2",
        "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User": { "department": "Shop" }
    })
}

/// The account behind a SCIM person.
async fn account(db: &Db, id: &str) -> users::Model {
    let row = scim_users::Entity::find_by_id(id).one(db.read()).await.unwrap().unwrap();
    users::Entity::find_by_id(row.user_id).one(db.read()).await.unwrap().unwrap()
}

/// The roles that a person has in a team.
async fn roles(db: &Db, team: &Team, user_id: &str) -> Vec<String> {
    let rows = members::Entity::find()
        .filter(members::Column::TeamId.eq(team.id.as_str()))
        .filter(members::Column::UserId.eq(user_id));
    rows.all(db.read()).await.unwrap().into_iter().map(|row| row.role_id).collect()
}

async fn set_role(web: &Web, team: &Team, group: &str, role: Value) -> Reply {
    let owner = web.session(&team.owner).await;
    let body = json!({ "role_id": role });
    web.call(&owner, &format!("PATCH /scim-groups/{group}"), body).await
}

async fn join(db: &Db, team: &Team, user_id: &str, role: &str) {
    let tx = db.begin_write().await.unwrap();
    let row = members::ActiveModel {
        id: Set(podnest_core::new_id("mbr")),
        team_id: Set(team.id.clone()),
        user_id: Set(user_id.to_owned()),
        role_id: Set(role.to_owned()),
        ..Default::default()
    };
    members::Entity::insert(row).exec_without_returning(&*tx).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn a_provider_creates_finds_changes_and_removes_a_person() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let find = "/Users?filter=userName eq \"Bob@Corp.example\"";
        assert_eq!(provider.get(find).await["totalResults"], 0);

        let made = provider.call("POST /Users", person("bob")).await.is(201);
        let id = made["id"].as_str().unwrap();
        assert_eq!(made["userName"], "bob@corp.example");
        assert_eq!(made["externalId"], "ext-bob");
        assert_eq!(made["active"], true);
        assert_eq!(made["name"]["givenName"], "bob");
        assert_eq!(made["emails"][0]["value"], "bob@corp.example");
        assert!(!made.to_string().contains("hunter2"));
        let location = format!("https://deploy.example.com/api/v1/scim/v2/Users/{id}");
        assert_eq!(made["meta"]["location"], location.as_str());
        let user = account(&db, id).await;
        assert_eq!((&*user.email, &*user.name), ("bob@corp.example", "bob Jones"));
        assert!(user.password_hash.is_none());
        assert_eq!(roles(&db, &team, &user.id).await, [ROLE_MEMBER]);

        assert_eq!(provider.get(find).await["Resources"][0]["id"], id);
        assert_eq!(provider.get(&format!("/Users/{id}")).await, made);

        // Entra ID writes the operation in upper case and names each field.
        let change = json!([
            { "op": "Replace", "path": "name.givenName", "value": "Robert" },
            { "op": "Replace", "path": "emails[type eq \"work\"].value", "value": "rob@corp.example" },
            { "op": "Add", "path": "urn:ietf:params:scim:schemas:extension:enterprise:2.0:User:department", "value": "IT" },
        ]);
        let changed = provider.patch(&format!("/Users/{id}"), change).await.is(200);
        assert_eq!(changed["name"]["givenName"], "Robert");
        let user = account(&db, id).await;
        assert_eq!((&*user.email, &*user.name), ("rob@corp.example", "Robert Jones"));

        let mut all = person("bob");
        all["userName"] = json!("bobby@corp.example");
        let changed = provider.call(&format!("PUT /Users/{id}"), all).await.is(200);
        assert_eq!(changed["userName"], "bobby@corp.example");
        assert_eq!(account(&db, id).await.email, "bob@corp.example");

        let gone = provider.call(&format!("DELETE /Users/{id}"), Value::Null).await;
        assert_eq!((gone.status, &*gone.text), (204, ""));
        provider.call(&format!("GET /Users/{id}"), Value::Null).await.is(404);
        assert!(users::Entity::find_by_id(user.id).one(db.read()).await.unwrap().is_none());
        // The same person can come back.
        provider.add("bob").await;
    })
    .await;
}

#[tokio::test]
async fn a_removed_person_loses_access_at_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let project = web.new_project(&owner, &team, "Shop").await;
        let read = format!("GET /projects/{project}");
        let provider = Provider::new(&web, &team).await;
        let id = provider.add("bob").await;
        let bob = account(&db, &id).await.id;

        let tx = db.begin_write().await.unwrap();
        let key = api_keys::ActiveModel {
            id: Set("key_bob".to_owned()),
            team_id: Set(team.id.clone()),
            user_id: Set(Some(bob.clone())),
            name: Set("laptop".to_owned()),
            token_hash: Set(podnest_api::guard::hash_token("pod_bob")),
            permissions: Set(Json(json!(["*"]))),
            ..Default::default()
        };
        api_keys::Entity::insert(key).exec_without_returning(&*tx).await.unwrap();
        let invite = invites::ActiveModel {
            id: Set("inv_bob".to_owned()),
            team_id: Set(team.id.clone()),
            email: Set("bob@corp.example".to_owned()),
            role_id: Set(ROLE_ADMIN.to_owned()),
            token_hash: Set("x".to_owned()),
            expires_at: Set(i64::MAX),
            ..Default::default()
        };
        invites::Entity::insert(invite).exec_without_returning(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let with_key = || {
            let request = Request::builder()
                .uri(format!("/api/v1/projects/{project}"))
                .header("authorization", "Bearer pod_bob");
            web.send(request.body(Body::empty()).unwrap())
        };
        let bob = web.session(&Actor::person(bob, None)).await;
        web.call(&bob, &read, Value::Null).await.is(200);
        with_key().await.is(200);

        assert_eq!(provider.set_active(&id, false).await.is(200)["active"], false);
        web.call(&bob, &read, Value::Null).await.fails(401, "signed_out");
        with_key().await.fails(401, "signed_out");
        assert_eq!(invites::Entity::find().count(db.read()).await.unwrap(), 0);
        // The provider still finds them, and can bring them back. The old session stays closed.
        assert_eq!(provider.get(&format!("/Users/{id}")).await["active"], false);
        // Entra ID sends a text instead of true or false.
        let back = json!([{ "op": "Replace", "path": "active", "value": "True" }]);
        assert_eq!(provider.patch(&format!("/Users/{id}"), back).await.is(200)["active"], true);
        web.call(&bob, &read, Value::Null).await.fails(401, "signed_out");
        with_key().await.fails(401, "signed_out");

        let bob = web.session(&Actor::person(account(&db, &id).await.id, None)).await;
        web.call(&bob, &read, Value::Null).await.is(200);
        provider.call(&format!("DELETE /Users/{id}"), Value::Null).await.is(204);
        web.call(&bob, &read, Value::Null).await.fails(401, "signed_out");
        assert_eq!(sessions::Entity::find().count(db.read()).await.unwrap(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_token_touches_only_its_own_team() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let provider = Provider::new(&web, &team).await;
        let stranger = Provider::new(&web, &other).await;
        let id = provider.add("bob").await;
        let group = provider.add_group("Shop", &[&id]).await;

        for (path, name) in
            [(format!("/Users/{id}"), "userName"), (format!("/Groups/{group}"), "displayName")]
        {
            let fake = format!("{}x", path);
            for (method, body) in [
                ("GET", Value::Null),
                ("PUT", json!({ name: "mine" })),
                (
                    "PATCH",
                    json!({ "Operations": [{ "op": "replace", "value": { name: "mine" } }] }),
                ),
                ("DELETE", Value::Null),
            ] {
                let real = stranger.call(&format!("{method} {path}"), body.clone()).await;
                let none = stranger.call(&format!("{method} {fake}"), body).await;
                assert_eq!((real.status, &real.text), (404, &none.text), "{method} {path}");
            }
        }
        for list in ["/Users", "/Groups"] {
            assert_eq!(stranger.get(list).await["totalResults"], 0);
        }
        let find = format!("/Groups?filter=members eq \"{id}\"");
        assert_eq!(stranger.get(&find).await["totalResults"], 0);
        let join = json!({ "displayName": "Mine", "members": [{ "value": id }] });
        stranger.call("POST /Groups", join).await.is(400);

        // Someone who has an account in another team has to be invited. Otherwise a company could
        // claim any person of this install by their email.
        let owner = json!({ "userName": "role_owner@team.example" });
        stranger.call("POST /Users", owner).await.is(409);
        assert!(roles(&db, &other, &team.owner.id).await.is_empty());
        assert_eq!(roles(&db, &team, &account(&db, &id).await.id).await, [ROLE_MEMBER]);
    })
    .await;
}

#[tokio::test]
async fn someone_in_two_teams_keeps_the_other_one() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let (provider, second) =
            (Provider::new(&web, &team).await, Provider::new(&web, &other).await);
        let id = provider.add("bob").await;
        let bob = account(&db, &id).await;
        join(&db, &other, &bob.id, ROLE_ADMIN).await;
        let session = web.session(&Actor::person(&bob.id, None)).await;

        // They are in the second team already, so its provider may send them too.
        let there = second.add("bob").await;
        assert_eq!(roles(&db, &other, &bob.id).await, [ROLE_ADMIN]);

        // The account now belongs to two teams, so neither of them may rename it.
        for (provider, id) in [(&provider, &id), (&second, &there)] {
            let change = json!([{ "op": "replace", "value": {
                "displayName": "Mallory", "emails": [{ "value": "evil@corp.example" }]
            } }]);
            let changed = provider.patch(&format!("/Users/{id}"), change).await.is(200);
            assert_eq!(changed["displayName"], "Mallory");
            assert_eq!(account(&db, id).await, bob);
        }

        provider.call(&format!("DELETE /Users/{id}"), Value::Null).await.is(204);
        assert!(roles(&db, &team, &bob.id).await.is_empty());
        assert_eq!(roles(&db, &other, &bob.id).await, [ROLE_ADMIN]);
        web.call(&session, "GET /me", Value::Null).await.is(200);
        assert_eq!(second.get(&format!("/Users/{there}")).await["active"], true);
    })
    .await;
}

#[tokio::test]
async fn people_who_were_already_there_are_connected_and_the_last_owner_stays() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let new = json!({ "userName": "Role_Owner@team.example", "displayName": "Someone" });
        let made = provider.call("POST /Users", new.clone()).await.is(201);
        let id = made["id"].as_str().unwrap();
        let owner = account(&db, id).await;
        // SCIM did not make this account, so it does not rename it either.
        assert_eq!((&owner.id, &*owner.name), (&team.owner.id, ROLE_OWNER));
        assert_eq!(roles(&db, &team, &owner.id).await, [ROLE_OWNER]);
        provider.call("POST /Users", new).await.is(409);

        let refused = provider.set_active(id, false).await.is(400);
        assert!(refused["detail"].as_str().unwrap().contains("last Owner"), "{refused}");
        provider.call(&format!("DELETE /Users/{id}"), Value::Null).await.is(400);
        assert_eq!(roles(&db, &team, &owner.id).await, [ROLE_OWNER]);

        let second = provider.add("bob").await;
        let second = account(&db, &second).await.id;
        let tx = db.begin_write().await.unwrap();
        members::Entity::delete_many()
            .filter(members::Column::UserId.eq(second.as_str()))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        join(&db, &team, &second, ROLE_OWNER).await;
        provider.set_active(id, false).await.is(200);
        assert!(roles(&db, &team, &owner.id).await.is_empty());
        // The account itself was there before, so it stays. It is in no team now, so nothing shows
        // that it is still the same person, and only an invite brings it back.
        provider.call(&format!("DELETE /Users/{id}"), Value::Null).await.is(204);
        assert_eq!(users::Entity::find_by_id(&owner.id).count(db.read()).await.unwrap(), 1);
        let again = json!({ "userName": "role_owner@team.example" });
        provider.call("POST /Users", again.clone()).await.is(409);
        assert!(roles(&db, &team, &owner.id).await.is_empty());
        join(&db, &team, &owner.id, ROLE_MEMBER).await;
        provider.call("POST /Users", again).await.is(201);
        assert_eq!(roles(&db, &team, &owner.id).await, [ROLE_MEMBER]);
    })
    .await;
}

/// Anyone who may invite can open the link themselves, and so have an account with someone else's
/// email and a password that they know. SCIM must not let that account into a team.
#[tokio::test]
async fn an_account_that_is_in_no_team_is_not_connected_by_its_email() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let tx = db.begin_write().await.unwrap();
        users::Entity::insert(users::ActiveModel {
            id: Set("usr_waiting".to_owned()),
            email: Set("ann@corp.example".to_owned()),
            name: Set("Ann".to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        provider.call("POST /Users", person("ann")).await.is(409);
        assert!(roles(&db, &team, "usr_waiting").await.is_empty());
        assert_eq!(scim_users::Entity::find().count(db.read()).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_provider_creates_changes_and_removes_a_group() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let (ann, bob, cat) =
            (provider.add("ann").await, provider.add("bob").await, provider.add("cat").await);
        let group = provider.add_group("Shop", &[&ann]).await;
        let one = format!("/Groups/{group}");
        let people = |group: &Value| {
            let members = group["members"].as_array().unwrap();
            let mut ids: Vec<_> =
                members.iter().map(|one| one["value"].as_str().unwrap().to_owned()).collect();
            ids.sort();
            ids
        };
        provider.call("POST /Groups", json!({ "displayName": "Shop" })).await.is(409);

        let change = json!([
            { "op": "Add", "path": "members", "value": [{ "value": bob }, { "value": cat }, { "value": ann }] },
            { "op": "Remove", "path": format!("members[value eq \"{ann}\"]") },
            { "op": "Replace", "path": "displayName", "value": "Store" },
        ]);
        let changed = provider.patch(&one, change).await.is(200);
        assert_eq!((people(&changed), &changed["displayName"]), (vec![bob.clone(), cat.clone()], &json!("Store")));
        // Entra ID names the people to remove in the value.
        let change = json!([{ "op": "Remove", "path": "members", "value": [{ "value": cat }] }]);
        assert_eq!(people(&provider.patch(&one, change).await.is(200)), std::slice::from_ref(&bob));

        assert_eq!(provider.get(&format!("/Users/{bob}")).await["groups"][0]["value"], group.as_str());
        let find = "/Groups?filter=displayName eq \"store\"&excludedAttributes=members";
        let found = provider.get(find).await;
        assert_eq!(found["totalResults"], 1);
        assert!(found["Resources"][0].get("members").is_none());

        let all = json!({ "displayName": "Store", "members": [{ "value": ann }] });
        assert_eq!(people(&provider.call(&format!("PUT {one}"), all).await.is(200)), std::slice::from_ref(&ann));
        let nobody = json!([{ "op": "add", "path": "members", "value": [{ "value": "scu_none" }] }]);
        provider.patch(&one, nobody).await.is(400);
        let change = json!([{ "op": "remove", "path": "members" }]);
        assert!(people(&provider.patch(&one, change).await.is(200)).is_empty());

        provider.call(&format!("DELETE {one}"), Value::Null).await.is(204);
        provider.call(&format!("GET {one}"), Value::Null).await.is(404);
        assert_eq!(provider.get("/Users").await["totalResults"], 3);
    })
    .await;
}

#[tokio::test]
async fn a_group_gives_its_people_a_role() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let (ann, bob) = (provider.add("ann").await, provider.add("bob").await);
        let (ann_id, bob_id) = (account(&db, &ann).await.id, account(&db, &bob).await.id);
        let group = provider.add_group("Leads", &[&ann]).await;
        assert_eq!(roles(&db, &team, &ann_id).await, [ROLE_MEMBER]);

        let done = set_role(&web, &team, &group, json!(ROLE_ADMIN)).await.is(200);
        assert_eq!(roles(&db, &team, &ann_id).await, [ROLE_ADMIN]);
        let owner = web.session(&team.owner).await;
        let list = web.call(&owner, "GET /scim-groups", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["role_id"], ROLE_ADMIN);
        assert_eq!(list["items"][0]["people"], 1);

        let one = format!("/Groups/{group}");
        let add = json!([{ "op": "add", "path": "members", "value": [{ "value": bob }] }]);
        provider.patch(&one, add).await.is(200);
        assert_eq!(roles(&db, &team, &bob_id).await, [ROLE_ADMIN]);
        // Leaving the group takes the role back. Being switched off and on again does not.
        let out = json!([{ "op": "remove", "path": format!("members[value eq \"{bob}\"]") }]);
        provider.patch(&one, out).await.is(200);
        assert_eq!(roles(&db, &team, &bob_id).await, [ROLE_MEMBER]);
        provider.set_active(&ann, false).await.is(200);
        assert!(roles(&db, &team, &ann_id).await.is_empty());
        provider.set_active(&ann, true).await.is(200);
        assert_eq!(roles(&db, &team, &ann_id).await, [ROLE_ADMIN]);

        // Of two groups, Admin wins over Member, whatever came first.
        let weak = provider.add_group("All", &[&ann, &bob]).await;
        set_role(&web, &team, &weak, json!(ROLE_MEMBER)).await.is(200);
        assert_eq!(roles(&db, &team, &ann_id).await, [ROLE_ADMIN]);

        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(roles(&db, &team, &ann_id).await, [ROLE_MEMBER]);
        set_role(&web, &team, &group, json!(ROLE_ADMIN)).await.is(200);
        provider.call(&format!("DELETE {one}"), Value::Null).await.is(204);
        assert_eq!(roles(&db, &team, &ann_id).await, [ROLE_MEMBER]);
    })
    .await;
}

#[tokio::test]
async fn scim_never_makes_an_owner_and_never_changes_one() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let provider = Provider::new(&web, &team).await;
        let new = json!({ "userName": "role_owner@team.example" });
        let owner = provider.call("POST /Users", new).await.is(201)["id"].clone();
        let group = provider.add_group("Leads", &[owner.as_str().unwrap()]).await;

        let tx = db.begin_write().await.unwrap();
        for (id, team_id, permissions) in [
            ("role_boss", &team.id, json!(["projects.read", "*"])),
            ("role_all", &team.id, json!(["*.*"])),
            ("role_theirs", &other.id, json!(["*.read"])),
            ("role_grows", &team.id, json!(["*.read"])),
        ] {
            let role = podnest_db::entities::roles::ActiveModel {
                id: Set(id.to_owned()),
                team_id: Set(Some(team_id.clone())),
                name: Set(id.to_owned()),
                permissions: Set(Json(permissions)),
                ..Default::default()
            };
            podnest_db::entities::roles::Entity::insert(role)
                .exec_without_returning(&*tx)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        for role in [ROLE_OWNER, "role_boss", "role_all", "role_theirs", "role_none"] {
            set_role(&web, &team, &group, json!(role)).await.fails(400, "invalid");
        }
        set_role(&web, &team, &group, json!("role_grows")).await.is(200);
        assert_eq!(roles(&db, &team, &team.owner.id).await, [ROLE_OWNER]);

        // The role becomes as strong as an Owner afterwards. Then the group no longer gives it.
        let tx = db.begin_write().await.unwrap();
        podnest_db::entities::roles::Entity::update_many()
            .col_expr(
                podnest_db::entities::roles::Column::Permissions,
                podnest_db::sea_orm::sea_query::Expr::value("[\"*\"]"),
            )
            .filter(podnest_db::entities::roles::Column::Id.eq("role_grows"))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let bob = provider.add("bob").await;
        let add = json!([{ "op": "add", "path": "members", "value": [{ "value": bob }] }]);
        provider.patch(&format!("/Groups/{group}"), add).await.is(200);
        assert_eq!(roles(&db, &team, &account(&db, &bob).await.id).await, [ROLE_MEMBER]);

        for person in [&team.admin, &team.member] {
            let session = web.session(person).await;
            let line = format!("PATCH /scim-groups/{group}");
            let body = json!({ "role_id": ROLE_ADMIN });
            web.call(&session, &line, body).await.fails(403, "forbidden");
        }
        let stranger = web.session(&other.owner).await;
        let line = format!("PATCH /scim-groups/{group}");
        web.call(&stranger, &line, json!({ "role_id": null })).await.fails(404, "not_found");
        // Leaving the field out must not take the role away by accident.
        let owner = web.session(&team.owner).await;
        web.call(&owner, &line, json!({})).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn only_an_owner_makes_tokens_and_a_deleted_one_stops_at_once() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let new = json!({ "team_id": team.id });
        for person in [&team.admin, &team.member] {
            let session = web.session(person).await;
            web.call(&session, "POST /scim-tokens", new.clone()).await.fails(403, "forbidden");
        }
        let stranger = web.session(&other.owner).await;
        web.call(&stranger, "POST /scim-tokens", new).await.fails(404, "not_found");

        let provider = Provider::new(&web, &team).await;
        provider.get("/Users").await;
        let owner = web.session(&team.owner).await;
        let list = web.call(&owner, "GET /scim-tokens", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["last_used_at"], web.cx.clock.now_ms());
        assert!(!list.to_string().contains(&provider.token));
        let theirs = web.call(&stranger, "GET /scim-tokens", Value::Null).await.is(200);
        assert_eq!(theirs["items"], json!([]));

        let row = scim_tokens::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert!(!row.token_hash.contains(&provider.token));
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains(&provider.token));
        assert!(!format!("{events:?}").contains(&row.token_hash));

        let delete = format!("DELETE /scim-tokens/{}", row.id);
        web.call(&stranger, &delete, Value::Null).await.fails(404, "not_found");
        web.call(&owner, &delete, Value::Null).await.is(200);
        let refused = provider.call("GET /Users", Value::Null).await.is(401);
        assert_eq!(refused["status"], "401");
        assert_eq!(refused["schemas"][0], "urn:ietf:params:scim:api:messages:2.0:Error");
    })
    .await;
}

/// Someone who may set up company login, but is no Admin, must not become one through a group.
#[tokio::test]
async fn nobody_gives_more_than_they_have_through_scim() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let group = provider.add_group("Leads", &[]).await;
        let tx = db.begin_write().await.unwrap();
        let role = podnest_db::entities::roles::ActiveModel {
            id: Set("role_login".to_owned()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Login".to_owned()),
            permissions: Set(Json(json!(["*.read", "sso.*", "deploys.*", "services.restart"]))),
            ..Default::default()
        };
        podnest_db::entities::roles::Entity::insert(role)
            .exec_without_returning(&*tx)
            .await
            .unwrap();
        members::Entity::update_many()
            .col_expr(
                members::Column::RoleId,
                podnest_db::sea_orm::sea_query::Expr::value("role_login"),
            )
            .filter(members::Column::UserId.eq(team.member.id.as_str()))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let session = web.session(&team.member).await;
        let line = format!("PATCH /scim-groups/{group}");
        let admin = json!({ "role_id": ROLE_ADMIN });
        web.call(&session, &line, admin).await.fails(403, "forbidden");
        web.call(&session, &line, json!({ "role_id": ROLE_MEMBER })).await.is(200);
    })
    .await;
}

#[tokio::test]
async fn only_scim_tokens_open_scim_and_they_open_nothing_else() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let provider = Provider::new(&web, &team).await;
        let owner = web.session(&team.owner).await;
        web.call(&owner, "GET /scim/v2/Users", Value::Null).await.is(401);
        web.call("", "GET /scim/v2/Users", Value::Null).await.is(401);
        let line = "GET /../../projects";
        assert_ne!(provider.call(line, Value::Null).await.status, 200);
        let request = Request::builder()
            .uri("/api/v1/projects")
            .header("authorization", format!("Bearer {}", provider.token));
        web.send(request.body(Body::empty()).unwrap()).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn lists_come_in_pages_and_wrong_requests_are_explained() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        for name in ["ann", "bob", "cat"] {
            provider.add(name).await;
        }
        let page = provider.get("/Users?startIndex=2&count=1").await;
        assert_eq!((&page["totalResults"], &page["startIndex"]), (&json!(3), &json!(2)));
        assert_eq!(page["Resources"][0]["userName"], "bob@corp.example");
        assert_eq!(page["itemsPerPage"], 1);
        assert_eq!(provider.get("/Users?count=0").await["Resources"], json!([]));
        let by_id = "/Users?filter=externalId eq \"ext-cat\" and userName eq \"cat@corp.example\"";
        assert_eq!(provider.get(by_id).await["totalResults"], 1);
        let none = "/Users?filter=externalId eq \"ext-cat\" and userName eq \"bob@corp.example\"";
        assert_eq!(provider.get(none).await["totalResults"], 0);

        for filter in ["userName co \"a\"", "userName eq", "shoeSize eq \"4\"", "userName eq \"a\" or id eq \"b\""] {
            let line = format!("GET /Users?filter={filter}");
            let wrong = provider.call(&line, Value::Null).await.is(400);
            assert_eq!(wrong["scimType"], "invalidFilter", "{filter}");
        }
        for body in [json!({}), json!({ "userName": "" }), json!({ "userName": "no-email" }), json!([])] {
            assert_eq!(provider.call("POST /Users", body).await.is(400)["status"], "400");
        }
        let id = provider.add("dan").await;
        for change in [
            json!([{ "op": "replace", "path": "active", "value": "maybe" }]),
            json!([{ "op": "remove", "path": "active" }]),
            json!([{ "op": "remove", "path": "userName" }]),
            json!([{ "op": "explode", "path": "active", "value": true }]),
            json!([{ "op": "replace", "path": "userName", "value": 5 }]),
            json!([{ "op": "remove" }]),
            json!("nothing"),
        ] {
            provider.patch(&format!("/Users/{id}"), change).await.is(400);
        }
        let taken = json!([{ "op": "replace", "path": "userName", "value": "ANN@corp.example" }]);
        let wrong = provider.patch(&format!("/Users/{id}"), taken).await.is(409);
        assert_eq!(wrong["scimType"], "uniqueness");
        let taken = json!([{ "op": "replace", "path": "emails", "value": [{ "value": "role_admin@team.example" }] }]);
        provider.patch(&format!("/Users/{id}"), taken).await.is(409);
        assert_eq!(provider.get(&format!("/Users/{id}")).await["active"], true);
        assert_eq!(provider.get("/ServiceProviderConfig").await["patch"]["supported"], true);
        assert_eq!(provider.get("/ResourceTypes").await["totalResults"], 2);
        assert_eq!(provider.get("/Schemas").await["totalResults"], 2);
    })
    .await;
}

#[tokio::test]
async fn every_change_is_recorded_and_sending_the_same_again_is_not() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let id = provider.add("bob").await;
        let group = provider.add_group("Shop", &[&id]).await;
        let count = || async { audit_events::Entity::find().count(db.read()).await.unwrap() };
        let before = count().await;
        // Providers repeat everything every 40 minutes. That must not fill the audit log.
        provider.call(&format!("PUT /Users/{id}"), person("bob")).await.is(200);
        provider.set_active(&id, true).await.is(200);
        let same = json!({ "displayName": "Shop", "members": [{ "value": id }] });
        provider.call(&format!("PUT /Groups/{group}"), same).await.is(200);
        assert_eq!(count().await, before);

        let line = format!("DELETE /Users/{id}?plan=true");
        assert_eq!(
            provider.call(&line, Value::Null).await.is(200)["change"]["before"]["active"],
            true
        );
        provider.set_active(&id, false).await.is(200);
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        let event = events.iter().max_by_key(|event| event.sequence).unwrap();
        assert_eq!(
            (&*event.action, event.team_id.as_deref()),
            ("scim.update_user", Some(&*team.id))
        );
        assert!(event.actor_id.as_deref().unwrap().starts_with("scim:sct_"));
        assert!(!format!("{events:?}").contains("hunter2"));
    })
    .await;
}

/// Whoever holds a token has power over every person that SCIM made, also over an Owner.
#[tokio::test]
async fn a_token_needs_everything_an_owner_may_do() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let boss = provider.add("boss").await;
        let user_id = account(&db, &boss).await.id;
        let tx = db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, ROLE_OWNER.into())
            .filter(members::Column::UserId.eq(&user_id))
            .exec(&*tx)
            .await
            .unwrap();
        // May do what a Member may, and look after the company login.
        let member = podnest_db::entities::roles::Entity::find_by_id(ROLE_MEMBER);
        let member = member.one(&*tx).await.unwrap().unwrap();
        let mut can: Vec<String> = serde_json::from_value(member.permissions.0).unwrap();
        can.push("sso.*".into());
        podnest_db::entities::roles::Entity::insert(podnest_db::entities::roles::ActiveModel {
            id: Set("role_help".into()),
            team_id: Set(Some(team.id.clone())),
            name: Set("Help".into()),
            permissions: Set(Json(json!(can))),
            built_in: Set(false),
        })
        .exec_without_returning(&*tx)
        .await
        .unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, "role_help".into())
            .filter(members::Column::UserId.eq(&team.member.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let help = web.session(&team.member).await;
        let new = json!({ "team_id": team.id });
        // With it they could change the Owner's email, or put the Owner out of the team.
        web.call(&help, "POST /scim-tokens", new).await.fails(403, "forbidden");
    })
    .await;
}

/// Otherwise a stolen token could lead to an Owner's account, by its new email.
#[tokio::test]
async fn an_owner_keeps_the_email_of_their_account() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let provider = Provider::new(&web, &team).await;
        let boss = provider.add("boss").await;
        let user_id = account(&db, &boss).await.id;
        let email = json!([{ "op": "replace", "path": "userName", "value": "new@corp.example" },
            { "op": "replace", "path": "emails", "value": [{ "value": "new@corp.example" }] }]);
        let back = json!([{ "op": "replace", "path": "emails",
            "value": [{ "value": "boss@corp.example" }] }]);
        let line = format!("/Users/{boss}");
        provider.patch(&line, email.clone()).await.is(200);
        assert_eq!(account(&db, &boss).await.email, "new@corp.example");
        provider.patch(&line, back).await.is(200);

        let tx = db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::RoleId, ROLE_OWNER.into())
            .filter(members::Column::UserId.eq(&user_id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        provider.patch(&line, email).await.is(200);
        assert_eq!(account(&db, &boss).await.email, "boss@corp.example");
    })
    .await;
}
