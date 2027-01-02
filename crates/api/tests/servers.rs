mod common;

use common::{Web, request};
use podnest_actions::{
    LOCAL_SERVER,
    areas::servers::{Credentials, SaveHostKey},
    run,
    testing::Team,
};
use podnest_api::guard;
use podnest_db::{
    entities::{api_keys, jobs, servers, usage_samples},
    kinds::{JobKind, JobState},
    sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
        sea_query::Expr,
    },
    testing::both,
};
use serde_json::{Value, json};

async fn add(web: &Web, cookie: &str, team: Option<&Team>, host: &str) -> String {
    let new = json!({ "team_id": team.map(|team| &team.id), "name": "Second", "host": host });
    let done = web.call(cookie, "POST /servers", new).await.is(200);
    done["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_server_is_added_changed_deleted_and_brought_back() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let one = format!("/servers/{id}");

        let server = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(server["host"], "203.0.113.7");
        assert_eq!((&server["port"], &server["username"]), (&json!(22), &json!("root")));
        assert_eq!(server["roles"], json!(["run", "build"]));
        assert_eq!(server["status"], "waiting");
        assert!(server["public_key"].as_str().unwrap().starts_with("ssh-ed25519 "));
        assert_eq!((&server["fingerprint"], &server["problem"]), (&Value::Null, &Value::Null));
        assert!(!server.to_string().contains("PRIVATE KEY"));

        let edit = json!({ "name": "Paris", "port": 2222, "builds_at_once": 3, "build_memory_mb": 3000, "build_minutes": 90 });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);
        let server = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!((&server["name"], &server["port"]), (&json!("Paris"), &json!(2222)));
        assert_eq!(server["builds_at_once"], 3);
        let edit = json!({ "build_minutes": null });
        web.call(&owner, &format!("PATCH {one}"), edit).await.is(200);

        let done = web.call(&owner, &format!("DELETE {one}"), Value::Null).await.is(200);
        web.call(&owner, &format!("GET {one}"), Value::Null).await.fails(404, "not_found");
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let back = web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);
        assert_eq!(back["public_key"], server["public_key"]);
        assert_eq!((&server["build_memory_mb"], &server["build_minutes"]), (&json!(3000), &json!(90)));
        assert_eq!((&back["build_memory_mb"], &back["build_minutes"]), (&json!(3000), &Value::Null));
    })
    .await;
}

#[tokio::test]
async fn a_wrong_private_key_is_refused_and_not_repeated() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let new = json!({
            "team_id": team.id, "name": "Second", "host": "203.0.113.7",
            "private_key": "my-secret-text",
        });
        let answer = web.call(&owner, "POST /servers", new).await;
        assert!(!answer.text.contains("my-secret-text"));
        assert!(answer.fails(400, "invalid").contains("OpenSSH"));
    })
    .await;
}

#[tokio::test]
async fn a_check_is_ordered_and_its_problem_is_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let read = format!("GET /servers/{id}");
        web.call(&owner, &format!("POST /servers/{id}/check"), Value::Null).await.is(200);
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!((&server["checking"], &server["problem"]), (&json!(true), &Value::Null));

        let job = jobs::Entity::find().one(web.cx.db.read()).await.unwrap().unwrap();
        assert_eq!((job.kind, &job.server_id), (JobKind::Check, &id));
        let finish = async |state: JobState, error: Option<&str>| {
            let mut job = job.clone().into_active_model();
            job.state = Set(state);
            job.error = Set(error.map(str::to_owned));
            let tx = web.cx.db.begin_write().await.unwrap();
            job.update(&*tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        finish(JobState::Failed, Some("Port 80 is in use.")).await;
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["checking"], false);
        assert_eq!(server["problem"], "Port 80 is in use.");
        // An old reason must not stay when a later try worked.
        finish(JobState::Done, Some("Port 80 is in use.")).await;
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["problem"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn a_new_key_can_be_trusted() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let line = format!("POST /servers/{id}/trust-new-key");
        let body = json!({ "fingerprint": "SHA256:FN1POMN0iIukYnqqF0RxL9mrDkhDJVxOkzgWxN+2eoc" });
        web.call(&member, &line, body.clone()).await.fails(403, "forbidden");
        web.call(&owner, &line, body.clone()).await.is(200);
        let local = format!("POST /servers/{LOCAL_SERVER}/trust-new-key");
        web.call(&owner, &local, body).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn another_key_waits_and_its_private_half_is_never_shown() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (owner, member) = (web.session(&team.owner).await, web.session(&team.member).await);
        let id = add(&web, &owner, Some(&team), "203.0.113.7").await;
        let (line, read) = (format!("POST /servers/{id}/change-key"), format!("GET /servers/{id}"));
        let body = json!({ "remove_old": true });
        web.call(&owner, &line, body.clone()).await.fails(409, "conflict");
        let tx = web.cx.db.begin_write().await.unwrap();
        let online = servers::Entity::update_many()
            .col_expr(servers::Column::Status, Expr::value("online"))
            .filter(servers::Column::Id.eq(&id));
        online.exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        // Nobody knows the server's own key yet, and without that Podnest never signs in.
        web.call(&owner, &line, body.clone()).await.fails(409, "conflict");
        let host_key = Credentials::generate().unwrap().public_key;
        let save = SaveHostKey { id: id.clone(), host_key };
        run(&web.cx, &team.owner, save).await.unwrap();

        web.call(&member, &line, body.clone()).await.fails(403, "forbidden");
        let wrong = json!({ "remove_old": true, "private_key": "nonsense" });
        web.call(&owner, &line, wrong).await.fails(400, "invalid");
        let before = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(before["next_public_key"], Value::Null);
        web.call(&owner, &line, body).await.is(200);
        let now = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!((&now["public_key"], &now["checking"]), (&before["public_key"], &json!(true)));
        assert!(now["next_public_key"].as_str().unwrap().starts_with("ssh-ed25519 "));
        assert!(!now.to_string().contains("PRIVATE KEY"));
        let local = format!("POST /servers/{LOCAL_SERVER}/change-key");
        web.call(&owner, &local, json!({ "remove_old": false })).await.fails(409, "conflict");
    })
    .await;
}

#[tokio::test]
async fn a_server_in_a_network_of_its_own_names_the_one_in_between() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let door = add(&web, &owner, None, "203.0.113.7").await;
        let new = json!({ "name": "Inside", "host": "10.0.0.2", "via_id": door });
        let done = web.call(&owner, "POST /servers", new).await.is(200);
        let (read, change) = (
            format!("GET /servers/{}", done["id"].as_str().unwrap()),
            format!("PATCH /servers/{}", done["id"].as_str().unwrap()),
        );
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["via_id"], json!(door));
        let wrong = json!({ "via_id": "srv_no" });
        web.call(&owner, &change, wrong).await.fails(400, "invalid");
        web.call(&owner, &change, json!({ "via_id": "" })).await.is(200);
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["via_id"], Value::Null);
    })
    .await;
}

#[tokio::test]
async fn usage_is_shown_newest_first_and_only_to_the_servers_team() {
    both(|db| async move {
        let (web, first) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&first.owner).await, web.session(&other.owner).await);
        for (server, at) in [(LOCAL_SERVER, 1), (LOCAL_SERVER, 2), ("srv_other", 3)] {
            let sample = usage_samples::ActiveModel {
                id: Set(format!("use_{at}")),
                server_id: Set(Some(server.to_owned())),
                service_id: Set(None),
                at: Set(at),
                cpu_milli: Set(at * 100),
                memory_bytes: Set(5),
                disk_bytes: Set(6),
                net_in: Set(0),
                net_out: Set(0),
                // An older sample has no totals.
                cpu_total_milli: Set((at == 2).then_some(4000)),
                memory_total_bytes: Set((at == 2).then_some(50)),
                disk_total_bytes: Set((at == 2).then_some(60)),
                swap_bytes: Set((at == 2).then_some(7)),
                swap_total_bytes: Set((at == 2).then_some(70)),
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }
        let path = format!("GET /servers/{LOCAL_SERVER}/usage?limit=1");
        let page = web.call(&owner, &path, Value::Null).await.is(200);
        assert_eq!(
            (&page["items"][0]["at"], &page["items"][0]["cpu_milli"]),
            (&json!(2), &json!(200))
        );
        let totals = [
            "cpu_total_milli",
            "memory_total_bytes",
            "disk_total_bytes",
            "swap_bytes",
            "swap_total_bytes",
        ];
        assert_eq!(
            totals.map(|name| &page["items"][0][name]),
            [4000, 50, 60, 7, 70].map(Value::from).each_ref()
        );
        let next = format!("{path}&after={}", page["next"].as_str().unwrap());
        let page = web.call(&owner, &next, Value::Null).await.is(200);
        assert_eq!(page["items"][0]["memory_total_bytes"], Value::Null);
        assert_eq!(
            (page["items"].as_array().unwrap().len(), &page["items"][0]["at"]),
            (1, &json!(1))
        );

        let refused = web.call(&stranger, &path, Value::Null).await;
        assert!([403, 404].contains(&refused.status), "{}", refused.text);
        web.call(&owner, "GET /servers/srv_none/usage", Value::Null).await.fails(404, "not_found");
    })
    .await;
}

#[tokio::test]
async fn the_heaviest_apps_of_a_server_come_first() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&team.owner).await, web.session(&other.owner).await);
        let second = add(&web, &owner, None, "203.0.113.7").await;
        let app = async |cookie: &str, team: &Team, name: &str| {
            let project = web.new_project(cookie, team, name).await;
            let line = format!("GET /environments?project_id={project}");
            let environments = web.call(cookie, &line, Value::Null).await.is(200);
            let environment = &environments["items"][0]["id"];
            let new = json!({ "environment_id": environment, "kind": "app", "name": name });
            let made = web.call(cookie, "POST /services", new).await.is(200);
            made["id"].as_str().unwrap().to_owned()
        };
        let light = app(&owner, &team, "Light").await;
        let heavy = app(&owner, &team, "Heavy").await;
        let quiet = app(&owner, &team, "Quiet").await;
        let theirs = app(&stranger, &other, "Theirs").await;
        // A copy of the light one runs on the second server.
        let tx = web.cx.db.begin_write().await.unwrap();
        let server = servers::Entity::find_by_id(&second).one(&*tx).await.unwrap().unwrap();
        let mut server = server.into_active_model();
        server.status = Set("online".into());
        server.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let copy = json!({ "server_ids": [second] });
        web.call(&owner, &format!("PUT /services/{light}/servers"), copy).await.is(200);

        let now = web.cx.clock.now_ms();
        let samples = [
            (&light, 1, 100, 10),
            (&heavy, 2, 1, 999),
            (&heavy, 1, 50, 500),
            (&theirs, 1, 900, 900),
            // It was measured too long ago.
            (&quiet, 5, 900, 900),
        ];
        for (at, (service, minutes, cpu, memory)) in samples.into_iter().enumerate() {
            let sample = usage_samples::ActiveModel {
                id: Set(format!("use_{at}")),
                service_id: Set(Some(service.clone())),
                server_id: Set(None),
                at: Set(now - minutes * 60_000),
                cpu_milli: Set(cpu),
                memory_bytes: Set(memory),
                disk_bytes: Set(0),
                net_in: Set(0),
                net_out: Set(0),
                ..Default::default()
            };
            let insert = usage_samples::Entity::insert(sample);
            insert.exec_without_returning(web.cx.db.usage()).await.unwrap();
        }
        let found = async |cookie: &str, server: &str| {
            let line = format!("GET /servers/{server}/heaviest");
            let all = web.call(cookie, &line, Value::Null).await.is(200);
            let of = |one: &Value| {
                let id = one["service_id"].as_str().unwrap().to_owned();
                (id, one["cpu_milli"].as_i64().unwrap(), one["memory_bytes"].as_i64().unwrap())
            };
            all["items"].as_array().unwrap().iter().map(of).collect::<Vec<_>>()
        };
        let (light, heavy) = ((light, 100, 10), (heavy, 50, 500));
        assert_eq!(found(&owner, LOCAL_SERVER).await, [heavy, light.clone()]);
        assert_eq!(found(&owner, &second).await, [light]);
        assert_eq!(found(&stranger, LOCAL_SERVER).await, [(theirs, 900, 900)]);

        let private = add(&web, &owner, Some(&team), "203.0.113.8").await;
        let line = format!("GET /servers/{private}/heaviest");
        web.call(&stranger, &line, Value::Null).await.fails(404, "not_found");
    })
    .await;
}

/// Everyone may put apps on a shared server, so they see it, but not how to reach it.
#[tokio::test]
async fn other_teams_see_only_the_name_of_a_shared_server() {
    both(|db| async move {
        let (web, first) = Web::with_team(db).await;
        let other = Team::add(&web.cx, "other").await;
        let (owner, stranger) = (web.session(&first.owner).await, web.session(&other.owner).await);
        let shared = add(&web, &owner, None, "203.0.113.7").await;
        let private = add(&web, &owner, Some(&first), "203.0.113.8").await;

        let list = web.call(&stranger, "GET /servers", Value::Null).await.is(200);
        let ids: Vec<_> = list["items"].as_array().unwrap().iter().map(|one| &one["id"]).collect();
        assert_eq!(ids.len(), 2, "{list}");
        assert!(ids.contains(&&json!(LOCAL_SERVER)) && ids.contains(&&json!(shared)));
        assert!(!list.to_string().contains("203.0.113"), "{list}");

        let one = format!("GET /servers/{shared}");
        let seen = web.call(&stranger, &one, Value::Null).await.is(200);
        assert_eq!(seen["name"], "Second");
        for hidden in ["host", "port", "username", "public_key", "fingerprint", "problem"] {
            assert_eq!(seen[hidden], Value::Null, "{hidden}");
        }
        let seen = web.call(&owner, &one, Value::Null).await.is(200);
        assert_eq!(seen["host"], "203.0.113.7");

        for line in ["GET", "DELETE", "PATCH"] {
            let body = if line == "PATCH" { json!({ "name": "Mine" }) } else { Value::Null };
            let call = async |id: &str| {
                web.call(&stranger, &format!("{line} /servers/{id}"), body.clone()).await
            };
            let (real, fake) = (call(&private).await, call("srv_none").await);
            assert_eq!((real.status, real.text), (404, fake.text), "{line}");
            let shared = call(&shared).await;
            assert!(line == "GET" || shared.status >= 400, "{line}");
        }
        let new = json!({ "name": "Mine", "host": "203.0.113.9" });
        assert!(web.call(&stranger, "POST /servers", new).await.status >= 400);
    })
    .await;
}

/// Nothing here reaches a cloud: that is tested with a stand-in in the engine.
#[tokio::test]
async fn a_purchase_needs_a_person() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let connect = json!({
            "team_id": team.id, "kind": "cloud", "provider": "hetzner", "name": "Our cloud",
            "settings": { "api_token": "secret-token" },
        });
        let cloud = web.call(&owner, "POST /connections", connect).await.is(200);
        let new = json!({
            "team_id": team.id, "name": "Paris", "connection_id": cloud["id"],
            "location": "fsn1", "size": "cx23", "image": "ubuntu-24.04",
            "monthly_price": "3.79 EUR", "order_key": "order-0001",
        });
        let line = "POST /servers/create-in-cloud";
        let plan = web.call(&owner, &format!("{line}?plan=true"), new.clone()).await.is(200);
        assert!(plan.to_string().contains("3.79 EUR a month"), "{plan}");

        let tx = web.cx.db.begin_write().await.unwrap();
        api_keys::Entity::update_many()
            .col_expr(api_keys::Column::TokenHash, Expr::value(guard::hash_token("pod_secret")))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let with_key = |ai: bool| {
            let mut request = request("", line, new.clone());
            let headers = request.headers_mut();
            headers.insert("authorization", "Bearer pod_secret".parse().unwrap());
            if ai {
                headers.insert("x-podnest-client", "mcp".parse().unwrap());
            }
            web.send(request)
        };
        with_key(false).await.fails(409, "conflict");
        with_key(true).await.is(202);
        // An Owner can't let an AI do this without asking.
        let edit = json!({ "values": { "mcp.allowed_actions": ["servers.rent"] } });
        let refused = web.call(&owner, "PATCH /settings", edit).await;
        assert_ne!(refused.status, 200, "{}", refused.text);
        assert!(jobs::Entity::find().one(web.cx.db.read()).await.unwrap().is_none());

        let done = web.call(&owner, line, new).await.is(200);
        let read = format!("GET /servers/{}", done["id"].as_str().unwrap());
        let server = web.call(&owner, &read, Value::Null).await.is(200);
        assert_eq!(server["host"], Value::Null);
        assert_eq!(
            (&server["rented"]["order"], &server["checking"]),
            (&json!("waiting"), &json!(true))
        );
        assert!(!server.to_string().contains("secret-token"));
        let back = format!("POST /servers/{}/remove-from-cloud", done["id"].as_str().unwrap());
        web.call(&owner, &back, Value::Null).await.fails(409, "conflict");

        let member = web.session(&team.member).await;
        let choices = format!("GET /connections/{}/servers-to-rent", cloud["id"].as_str().unwrap());
        web.call(&member, &choices, Value::Null).await.fails(403, "forbidden");
    })
    .await;
}
