mod common;

use std::collections::BTreeSet;

use common::{Web, request};
use podnest_actions::{ActorKind, Registry};
use podnest_api::{description, guard};
use podnest_db::{
    entities::{api_keys, audit_events, plans},
    sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait, IntoActiveModel},
    testing::both,
    values::Json,
};
use serde_json::{Value, json};

/// Method, path and the description of every operation.
fn operations() -> Vec<(String, String, Value)> {
    let api = serde_json::to_value(description()).unwrap();
    let mut all = Vec::new();
    for (path, item) in api["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            if ["get", "post", "put", "patch", "delete"].contains(&&**method) {
                all.push((method.to_uppercase(), path.clone(), operation.clone()));
            }
        }
    }
    all
}

#[test]
fn every_change_goes_through_an_action() {
    let names = Registry::collect().names();
    let exempt = |path: &str| {
        guard::EXEMPT
            .iter()
            .any(|(free, _)| path == *free || (free.ends_with('/') && path.starts_with(free)))
    };
    let mut wrong = Vec::new();
    for (method, path, operation) in operations() {
        let action = operation["x-podnest-action"].as_str();
        let fine = method == "GET"
            || operation["x-podnest-planned"] == true
            || exempt(&path)
            || action.is_some_and(|action| names.contains(&action));
        if !fine {
            wrong.push(format!("{method} {path}"));
        }
    }
    assert!(wrong.is_empty(), "these routes change something without an action: {wrong:#?}");
}

/// Copied by hand from the table in docs/api.md. `CRUD` is written out below.
const PLANNED: &str = "
POST /setup, POST /sign-in, POST /sign-out, GET /me, GET /me/sessions, GET /me/passkeys,
POST /me/two-factor, GET /sso/{}/start, GET /sso/{}/callback,
CRUD /teams, CRUD /members, CRUD /roles, CRUD /sso-connections,
GET /invites, POST /invites, DELETE /invites/{}, GET /scim-tokens, POST /scim-tokens,
DELETE /scim-tokens/{},
CRUD /api-keys, CRUD /limits, GET /scim/v2/Users, POST /scim/v2/Users,
PATCH /scim/v2/Users/{}, DELETE /scim/v2/Users/{}, GET /scim/v2/Groups, POST /scim/v2/Groups,
PATCH /scim/v2/Groups/{},
GET /audit-events, GET /audit-events/export, POST /audit-events/{}/undo, GET /bin,
POST /bin/{}/restore, GET /plans, POST /plans/{}/approve, POST /plans/{}/reject, POST /plans/{}/reveal,
CRUD /projects, POST /projects/{}/duplicate, GET /projects/{}/export, POST /projects/import,
CRUD /environments, CRUD /tags,
CRUD /services, POST /services/{}/restart, POST /services/{}/stop, POST /services/{}/start,
POST /services/{}/move, GET /services/{}/logs, GET /services/{}/usage, GET /services/{}/terminal,
CRUD /services/{}/env-vars, CRUD /services/{}/domains, CRUD /services/{}/volumes,
CRUD /services/{}/crons, POST /services/{}/crons/{}/run, GET /services/{}/crons/{}/runs,
CRUD /servers/{}/crons, POST /servers/{}/crons/{}/run, GET /servers/{}/crons/{}/runs,
GET /services/{}/deploy-hooks, POST /services/{}/deploy-hooks,
DELETE /services/{}/deploy-hooks/{}, GET /services/{}/files, POST /services/{}/files,
DELETE /services/{}/files,
GET /deploys, POST /services/{}/deploys, GET /deploys/{}, GET /deploys/{}/logs,
POST /deploys/{}/cancel, POST /deploys/{}/rollback, POST /services/{}/resume,
POST /services/{}/upload, GET /services/{}/previews, POST /previews/{}/close,
POST /databases/{}/password, POST /databases/{}/public-access, GET /databases/{}/connection,
CRUD /backup-stores, CRUD /backup-plans, GET /backups, POST /backups, POST /backups/{}/restore,
POST /backups/{}/verify, GET /templates, GET /templates/{}, POST /templates/{}/install,
POST /services/{}/update, CRUD /connections, GET /connections/{}/repos,
GET /connections/{}/branches, GET /providers,
CRUD /servers, POST /servers/{}/check, POST /servers/create-in-cloud, GET /servers/{}/usage,
GET /servers/{}/containers, GET /servers/{}/images, GET /servers/{}/terminal,
CRUD /notification-targets, POST /notification-targets/{}/test, GET /alerts,
POST /imports/dokploy, POST /imports/coolify, GET /imports/{},
GET /settings, PATCH /settings, GET /system/health, GET /system/version, POST /system/update,
GET /system/doctor,
POST /hooks/github, POST /hooks/git/{}, POST /hooks/deploy/{}, POST /hooks/build/{}";

#[test]
fn every_route_in_the_plan_exists() {
    let nameless = |path: &str| {
        path.split('/')
            .map(|part| if part.starts_with('{') { "{}" } else { part })
            .collect::<Vec<_>>()
            .join("/")
    };
    let there: BTreeSet<_> = operations()
        .into_iter()
        .map(|(method, path, _)| format!("{method} {}", nameless(&path)))
        .collect();
    let mut missing = Vec::new();
    for route in PLANNED.split(',').map(str::trim) {
        let wanted = match route.strip_prefix("CRUD ") {
            None => vec![route.to_owned()],
            Some(path) => vec![
                format!("GET {path}"),
                format!("POST {path}"),
                format!("GET {path}/{{}}"),
                format!("PATCH {path}/{{}}"),
                format!("DELETE {path}/{{}}"),
            ],
        };
        missing.extend(wanted.into_iter().filter(|route| !there.contains(route)));
    }
    assert!(missing.is_empty(), "missing: {missing:#?}");
}

#[test]
fn every_operation_has_its_own_name_and_every_type_is_described() {
    let mut names = BTreeSet::new();
    for (method, path, operation) in operations() {
        let name = operation["operationId"].as_str().unwrap().to_owned();
        assert!(names.insert(name.clone()), "{method} {path}: {name} is used twice");
    }
    let api = serde_json::to_value(description()).unwrap();
    let text = api.to_string();
    for link in text.split("\"#/components/schemas/").skip(1) {
        let name = link.split('"').next().unwrap();
        assert!(api["components"]["schemas"][name].is_object(), "{name} is not described");
    }
}

/// The dashboard, the CLI and the SDK are made from this file.
#[test]
fn the_saved_description_is_up_to_date() {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dashboard/src/api/openapi.json");
    let saved = std::fs::read_to_string(file).unwrap_or_default();
    let now = podnest_api::description_text();
    assert!(saved == now, "run `make api` and commit dashboard/src/api/openapi.json");
}

/// The description keeps only one of two types with the same name, so one of their routes would show
/// the wrong fields. `#[schema(as = OtherName)]` gives a type another name.
#[test]
fn no_two_types_share_a_name_in_the_description() {
    let mut folders = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))];
    let mut found = std::collections::BTreeMap::<String, Vec<String>>::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.ends_with("tests") {
                folders.push(path);
            } else if path.extension().is_some_and(|end| end == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                // What comes after each derive, up to the start of the type's fields.
                for part in text.split("#[derive(").skip(1) {
                    let (derives, rest) = part.split_once(")]").unwrap_or_default();
                    if !derives.contains("ToSchema") {
                        continue;
                    }
                    let head = rest.split(['{', ';']).next().unwrap_or_default();
                    let after = |word| head.split_once(word).map(|(_, name): (&str, &str)| name);
                    let name = after("as = ").or(after("struct ")).or(after("enum "));
                    let name = name.unwrap_or_else(|| panic!("a type in {}", path.display()));
                    let end = |c: char| !c.is_alphanumeric() && c != '_';
                    let name = name.split(end).next().unwrap_or_default();
                    found.entry(name.to_owned()).or_default().push(path.display().to_string());
                }
            }
        }
    }
    assert!(found.len() > 50, "found only {}", found.len());
    found.retain(|_, places| places.len() > 1);
    assert!(found.is_empty(), "types with the same name: {found:#?}");
}

#[tokio::test]
async fn a_planned_route_says_so() {
    both(|db| async move {
        let (web, _) = Web::with_team(db).await;
        // Whichever is left, so that building one breaks no test.
        let planned = operations().into_iter().find(|(method, path, operation)| {
            method == "GET" && !path.contains('{') && operation["x-podnest-planned"] == true
        });
        if let Some((_, path, _)) = planned {
            web.call("", &format!("GET {path}"), Value::Null).await.fails(501, "not_built_yet");
        }
        web.call("", "GET /nothing", Value::Null).await.fails(404, "not_found");
        web.call("", "DELETE /system/health", Value::Null).await.fails(405, "invalid");
    })
    .await;
}

#[tokio::test]
async fn health_needs_no_sign_in() {
    both(|db| async move {
        let (web, _) = Web::with_team(db).await;
        web.call("", "GET /system/health", Value::Null).await.is(200);
        web.call("", "GET /system/version", Value::Null).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn a_missing_engine_is_reported_and_stops_nothing() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let version = web.call(&owner, "GET /system/version", Value::Null).await.is(200);
        assert_eq!(version["engine"]["status"], "unreachable");
        web.new_project(&owner, &team, "Still works").await;
    })
    .await;
}

#[tokio::test]
async fn another_site_cannot_send_changes() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let new = json!({ "team_id": team.id, "name": "Shop" });
        for origin in ["https://evil.example", "https://app.deploy.example.com", "null"] {
            let mut request = request(&owner, "POST /projects", new.clone());
            request.headers_mut().insert("origin", origin.parse().unwrap());
            web.send(request).await.fails(403, "forbidden");
        }
        let mut request = request(&owner, "POST /projects", new);
        request.headers_mut().insert("origin", "https://deploy.example.com".parse().unwrap());
        web.send(request).await.is(200);
    })
    .await;
}

/// A SAML provider sends the person back with a form on its own website.
#[tokio::test]
async fn only_the_sso_callback_takes_a_form_from_another_site() {
    both(|db| async move {
        let (web, _) = Web::with_team(db).await;
        let from_outside = |line: &str| {
            let mut request = request("", line, Value::Null);
            request.headers_mut().insert("origin", "https://login.example".parse().unwrap());
            web.send(request)
        };
        // It gets past the check. What it answers then is up to its route.
        assert_ne!(from_outside("POST /sso/sso_01abc/callback").await.status, 403);
        for line in [
            "POST /sso/sso_01abc/callback/",
            "POST /sso/sso_01abc/callback/x",
            "POST /sso/sso_01abc//callback",
            "POST /sso//callback",
            "POST /sso/callback",
            "POST /sso/a/b/callback",
            "POST /sso/a%2Fb/callback",
            "POST /sso/a%2fcallback",
            "POST /sso/../callback",
            "POST /sso/sso_01abc/Callback",
            "POST /SSO/sso_01abc/callback",
            "POST /sso/sso_01abc/link",
            "POST /sso/sso_01abc/start",
            "POST /x/sso/sso_01abc/callback",
            "PUT /sso/sso_01abc/callback",
            "PATCH /sso/sso_01abc/callback",
            "DELETE /sso/sso_01abc/callback",
            "POST /sso-connections",
            "POST /sign-in",
            "POST /projects",
        ] {
            let reply = from_outside(line).await;
            assert_eq!(reply.status, 403, "{line}: {}", reply.text);
        }
    })
    .await;
}

#[tokio::test]
async fn wrong_input_names_the_field() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let wrong = json!({ "team_id": team.id, "name": 5 });
        let body = web.call(&owner, "POST /projects", wrong).await.is(400);
        assert_eq!(body["error"]["field"], "name");
        let missing = json!({ "team_id": team.id });
        let body = web.call(&owner, "POST /projects", missing).await.is(400);
        assert_eq!(body["error"]["field"], "name");
    })
    .await;
}

#[tokio::test]
async fn a_key_works_until_it_expires_and_an_ai_must_ask_first() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;
        let key = api_keys::Entity::find_by_id(&team.key.id).one(db.read()).await.unwrap();
        let mut key = key.unwrap().into_active_model();
        key.token_hash = Set(guard::hash_token("pod_secret"));
        key.expires_at = Set(Some(web.cx.clock.now_ms() + 1000));
        let tx = db.begin_write().await.unwrap();
        key.update(&*tx).await.unwrap();
        tx.commit().await.unwrap();

        let with_key = |line: &str, mcp: bool| {
            let mut request = request("", line, Value::Null);
            let headers = request.headers_mut();
            headers.insert("authorization", "Bearer pod_secret".parse().unwrap());
            if mcp {
                headers.insert("x-podnest-client", "mcp".parse().unwrap());
            }
            request
        };
        let list = web.send(with_key("GET /projects", false)).await.is(200);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);

        let delete = format!("DELETE /projects/{id}");
        let waiting = web.send(with_key(&delete, true)).await.is(202);
        let plan = waiting["plan_id"].as_str().unwrap();
        web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.is(200);
        let row = plans::Entity::find_by_id(plan).one(db.read()).await.unwrap().unwrap();
        assert_eq!(row.actor_type, "mcp");
        let member = web.session(&team.member).await;
        let approve = format!("POST /plans/{plan}/approve");
        web.call(&member, &approve, Value::Null).await.fails(403, "forbidden");
        web.call(&owner, &approve, Value::Null).await.is(200);
        web.call(&owner, &format!("GET /projects/{id}"), Value::Null).await.fails(404, "not_found");

        team.clock.advance(std::time::Duration::from_secs(1));
        web.send(with_key("GET /projects", false)).await.fails(401, "signed_out");
    })
    .await;
}

#[tokio::test]
async fn only_the_first_teams_owner_changes_the_install() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = podnest_actions::testing::Team::add(&web.cx, "other").await;
        let edit = json!({ "values": { "name": "Our server" } });

        let stranger = web.session(&other.owner).await;
        web.call(&stranger, "PATCH /settings", edit.clone()).await.fails(404, "not_found");
        web.call(&stranger, "GET /settings", Value::Null).await.fails(404, "not_found");
        let admin = web.session(&team.admin).await;
        web.call(&admin, "PATCH /settings", edit.clone()).await.fails(403, "forbidden");

        let owner = web.session(&team.owner).await;
        let done = web.call(&owner, "PATCH /settings", edit).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({ "name": "Our server" }));
        let undo = format!("POST /audit-events/{}/undo", done["audit_event_id"].as_str().unwrap());
        web.call(&owner, &undo, Value::Null).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"], json!({}));

        let unknown = json!({ "values": { "nope": 1 } });
        web.call(&owner, "PATCH /settings", unknown).await.fails(400, "invalid");
        let wrong = json!({ "values": { "mcp.allowed_actions": "everything" } });
        web.call(&owner, "PATCH /settings", wrong).await.fails(400, "invalid");
    })
    .await;
}

#[tokio::test]
async fn each_team_sees_only_its_own_audit_log() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = podnest_actions::testing::Team::add(&web.cx, "other").await;
        let owner = web.session(&team.owner).await;
        web.new_project(&owner, &team, "Shop").await;
        let stranger = web.session(&other.owner).await;
        let list = web.call(&stranger, "GET /audit-events", Value::Null).await.is(200);
        assert_eq!(list["items"], json!([]));
        let list = web.call(&owner, "GET /audit-events", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["action"], "projects.create");

        // Nobody's name is in a record without an actor, so it must not match anyone.
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert!(events.iter().all(|event| event.actor_id.is_some()), "{events:?}");
        assert_eq!(team.owner.kind, ActorKind::Person);
    })
    .await;
}

#[tokio::test]
async fn settings_that_were_saved_as_json_come_back() {
    // `Json` keeps lists as lists on both databases.
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let list = json!(["projects.delete"]);
        let edit = json!({ "values": { "mcp.allowed_actions": list } });
        web.call(&owner, "PATCH /settings", edit).await.is(200);
        let settings = web.call(&owner, "GET /settings", Value::Null).await.is(200);
        assert_eq!(settings["values"]["mcp.allowed_actions"], Json(list).0);
    })
    .await;
}

/// The approval depends on the key, not on what the program that uses it says about itself.
#[tokio::test]
async fn a_key_made_for_an_ai_cannot_skip_the_approval() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let owner = web.session(&team.owner).await;
        let id = web.new_project(&owner, &team, "Shop").await;

        let tx = db.begin_write().await.unwrap();
        let key = api_keys::Entity::find_by_id(&team.key.id).one(&*tx).await.unwrap().unwrap();
        for token in ["pod_ai", "pod_other_ai"] {
            let mut key = key.clone().into_active_model();
            key.id = Set(token.to_owned());
            key.token_hash = Set(guard::hash_token(token));
            key.for_ai = Set(true);
            api_keys::Entity::insert(key).exec_without_returning(&*tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        // Straight to the API, without the header that Podnest's own MCP server sends.
        let with = |token: &str, line: &str, body: Value| {
            let mut request = request("", line, body);
            let value = format!("Bearer {token}").parse().unwrap();
            request.headers_mut().insert("authorization", value);
            web.send(request)
        };
        let ai = |line: &str, body: Value| with("pod_ai", line, body);

        let one = format!("/projects/{id}");
        let waiting = ai(&format!("DELETE {one}"), Value::Null).await.is(202);
        let own = waiting["plan_id"].as_str().unwrap().to_owned();

        // It cannot decide about a plan, its own or another key's.
        let waiting = with("pod_other_ai", &format!("DELETE {one}"), Value::Null).await.is(202);
        let others = waiting["plan_id"].as_str().unwrap().to_owned();
        for plan in [own, others] {
            for verb in ["approve", "reject"] {
                let line = format!("POST /plans/{plan}/{verb}");
                ai(&line, Value::Null).await.fails(403, "forbidden");
            }
        }
        web.call(&owner, &format!("GET {one}"), Value::Null).await.is(200);

        // Nor change what it may do without asking.
        let edit = json!({ "values": { "mcp.allowed_actions": ["projects.delete"] } });
        ai("PATCH /settings", edit).await.is(202);
        ai(&format!("DELETE {one}"), Value::Null).await.is(202);

        // Taking back a harmless change can be a risky one.
        let new = json!({ "team_id": team.id, "name": "Blog" });
        let made = web.call(&owner, "POST /projects", new).await.is(200);
        let undo = format!("POST /audit-events/{}/undo", made["audit_event_id"].as_str().unwrap());
        ai(&undo, Value::Null).await.is(202);
        let blog = format!("GET /projects/{}", made["id"].as_str().unwrap());
        web.call(&owner, &blog, Value::Null).await.is(200);

        // Harmless changes still work, and the record says that an AI made them.
        ai(&format!("PATCH {one}"), json!({ "name": "Store" })).await.is(200);
        let list = web.call(&owner, "GET /audit-events?limit=1", Value::Null).await.is(200);
        assert_eq!(list["items"][0]["actor_type"], "mcp");
    })
    .await;
}
