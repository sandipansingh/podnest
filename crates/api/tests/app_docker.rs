//! Ports of the server, config files, folders of the server and Docker options of an app. What they do
//! is tested with real containers in `crates/engine/tests/app_docker.rs`.

mod common;

use common::Web;
use podnest_actions::{areas::volumes::RestoreVolume, run, testing::Team};
use podnest_db::{
    Db,
    entities::api_keys,
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
};
use serde_json::{Value, json};

struct Shop {
    web: Web,
    team: Team,
    owner: String,
    app: String,
}

async fn shop(db: Db) -> Shop {
    let (web, team) = Web::with_team(db).await;
    let owner = web.session(&team.owner).await;
    let project = web.new_project(&owner, &team, "Shop").await;
    let line = format!("GET /environments?project_id={project}");
    let environments = web.call(&owner, &line, Value::Null).await.is(200);
    let new = json!({
        "environment_id": environments["items"][0]["id"],
        "kind": "app",
        "name": "Shop",
        "source": { "kind": "github", "repo": "someone/shop" },
    });
    let app = web.call(&owner, "POST /services", new).await.is(200);
    let app = app["id"].as_str().unwrap().to_owned();
    Shop { web, team, owner, app }
}

#[tokio::test]
async fn an_app_opens_and_closes_ports() {
    both(|db| async move {
        let Shop { web, team, owner, app } = shop(db).await;
        let member = web.session(&team.member).await;
        let (get, put) =
            (format!("GET /services/{app}/ports"), format!("PUT /services/{app}/ports"));
        let none = json!({ "ports": [], "problem": null });
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), none);
        let wanted = json!({ "ports": [
            { "container": 25565, "server": 25565 }, { "container": 19132, "protocol": "udp" },
            { "container": 9000, "local_only": true },
        ] });
        web.call(&member, &put, wanted.clone()).await.fails(403, "forbidden");
        let done = web.call(&owner, &put, wanted).await.is(200);
        let ports = json!([
            { "server": 20000, "container": 9000, "protocol": "tcp", "local_only": true },
            { "server": 20000, "container": 19132, "protocol": "udp" },
            { "server": 25565, "container": 25565, "protocol": "tcp" },
        ]);
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200)["ports"], ports);
        for server in [0, 22, 80, 443] {
            let wrong = json!({ "ports": [{ "container": 1, "server": server }] });
            web.call(&owner, &put, wrong).await.fails(400, "invalid");
        }
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(web.call(&owner, &get, Value::Null).await.is(200), none);
    })
    .await;
}

#[tokio::test]
async fn a_config_file_is_only_read_by_people_who_may_change_it() {
    both(|db| async move {
        let Shop { web, team, owner, app } = shop(db).await;
        let member = web.session(&team.member).await;
        let secret = "password = hunter2-in-a-file";
        let new = json!({ "name": "Settings", "mount_path": "/etc/shop.toml", "content": secret });
        let post = format!("POST /services/{app}/config-files");
        web.call(&member, &post, new.clone()).await.fails(403, "forbidden");
        let made = web.call(&owner, &post, new).await.is(200);
        assert!(!made.to_string().contains("hunter2"), "{made}");
        let file = made["id"].as_str().unwrap();
        let line = |method: &str| format!("{method} /services/{app}/config-files/{file}");

        let list = web.call(&member, &format!("GET /services/{app}/volumes"), Value::Null).await;
        let list = list.is(200);
        assert_eq!(
            (&list["items"][0]["kind"], &list["items"][0]["read_only"]),
            (&json!("file"), &json!(true))
        );
        assert!(!list.to_string().contains("hunter2"));
        web.call(&member, &line("GET"), Value::Null).await.fails(403, "forbidden");
        let read =
            async || web.call(&owner, &line("GET"), Value::Null).await.is(200)["content"].clone();
        assert_eq!(read().await, json!(secret));

        let changed = web.call(&owner, &line("PUT"), json!({ "content": "new" })).await.is(200);
        assert_eq!(read().await, json!("new"));
        let history = web.call(&owner, "GET /audit-events", Value::Null).await.is(200);
        assert!(!history.to_string().contains("hunter2"), "{history}");
        let undo =
            format!("POST /audit-events/{}/undo", changed["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        assert_eq!(read().await, json!(secret));

        // Nobody approves a GET.
        let row = api_keys::Entity::find_by_id(&team.key.id).one(web.cx.db.read()).await.unwrap();
        let mut row = row.unwrap().into_active_model();
        row.token_hash = Set(podnest_api::guard::hash_token("pod_secret"));
        let tx = web.cx.db.begin_write().await.unwrap();
        row.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        for (client, status) in [("cli", 200), ("mcp", 403)] {
            let mut ask = common::request("", &line("GET"), Value::Null);
            ask.headers_mut().insert("authorization", "Bearer pod_secret".parse().unwrap());
            ask.headers_mut().insert("x-podnest-client", client.parse().unwrap());
            assert_eq!(web.send(ask).await.status, status, "{client}");
        }

        let large = json!({ "content": "x".repeat(256 * 1024 + 1) });
        web.call(&owner, &line("PUT"), large).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_install_gives_folders_of_the_server() {
    both(|db| async move {
        let Shop { web, team, owner, app } = shop(db).await;
        let admin = web.session(&team.admin).await;
        let post = format!("POST /services/{app}/server-folders");
        let new = |path: &str| json!({ "name": path, "server_path": path, "mount_path": "/films" });
        web.call(&admin, &post, new("/mnt/films")).await.fails(403, "forbidden");
        for private in ["/", "/etc", "/var", "/var/run/docker.sock", "/root", "mnt", "/mnt/../etc"]
        {
            web.call(&owner, &post, new(private)).await.fails(400, "invalid");
        }
        let made = web.call(&owner, &post, new("/mnt/films/")).await.is(200);
        let folder = made["id"].as_str().unwrap();
        let line = format!("/services/{app}/volumes/{folder}");
        let seen = web.call(&owner, &format!("GET {line}"), Value::Null).await.is(200);
        assert_eq!(
            (&seen["server_path"], &seen["read_only"]),
            (&json!("/mnt/films"), &json!(true))
        );

        // Whoever decides what runs beside it has the folder too.
        let patch = format!("PATCH /services/{app}");
        let command = json!({ "settings": { "start_command": "cat /films/*" } });
        web.call(&admin, &patch, command.clone()).await.fails(403, "forbidden");
        web.call(&admin, &patch, json!({ "name": "Films" })).await.is(200);
        web.call(&owner, &patch, command).await.is(200);
        let file = json!({ "name": "x", "mount_path": "/app/x.js", "content": "x" });
        let files = format!("POST /services/{app}/config-files");
        web.call(&admin, &files, file).await.fails(403, "forbidden");

        // Taking it away needs no more than for other volumes. Bringing it back does.
        web.call(&admin, &format!("DELETE {line}"), Value::Null).await.is(200);
        let back = RestoreVolume { id: folder.to_owned() };
        let error = run(&web.cx, &team.admin, back).await.err().unwrap();
        assert_eq!(error.code(), "forbidden");
    })
    .await;
}
