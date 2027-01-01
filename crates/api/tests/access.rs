//! Who may do what, on every route there is. New routes are found by themselves: the API
//! description names their action, and the data they need is made through the API.
mod common;

use std::collections::BTreeMap;

use common::Web;
use podnest_actions::{
    BUILT_IN_ROLES, LOCAL_SERVER, ROLE_ADMIN, ROLE_MEMBER, Registry, Risk, testing::Team,
};
use podnest_db::{
    entities::{audit_events, members},
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, sea_query::Expr},
    testing::both,
};
use serde_json::{Value, json};

const SECRET: &str = "hunter2-never-show-this";

/// All that a Member may change.
const MEMBER_MAY: [&str; 3] = ["deploys.create", "deploys.rollback", "services.restart"];

/// What someone who is not signed in may read, because the sign-in page needs it, because it sends
/// visitors of a hosted app to that page, or because a team switched on a public status page. A new address here is open to the whole internet,
/// so add one only when it must be.
const OPEN: [&str; 6] = ["/system/health", "/branding", "/sign-in/", "/sso/", "/gate/", "/status/"];

/// Takes only a token of its own, never a session.
const SCIM: &str = "/scim/v2/";

fn may(role: &str, permission: &str) -> bool {
    let (.., patterns) = BUILT_IN_ROLES.iter().find(|(id, ..)| *id == role).unwrap();
    patterns.iter().any(|pattern| match pattern.split_once('*') {
        Some((before, after)) => permission.starts_with(before) && permission.ends_with(after),
        None => *pattern == permission,
    })
}

#[test]
fn a_member_may_only_deploy_go_back_and_restart() {
    for entry in Registry::collect().entries() {
        let expected = MEMBER_MAY.contains(&entry.permission);
        assert_eq!(may(ROLE_MEMBER, entry.permission), expected, "{}", entry.name);
        // Everyone in a team has `*.read`.
        assert!(!entry.permission.ends_with(".read"), "{} changes something", entry.name);
    }
}

/// An AI needs a person's approval for these.
#[test]
fn giving_access_and_losing_data_are_risky() {
    let access = [
        "teams.",
        "members.",
        "roles.",
        "invites.",
        "limits.",
        "settings.",
        "keys.",
        "api_keys.",
        "sso.",
        "sso_connections.",
        "scim.",
        "scim_tokens.",
        "connections.",
        "notification_targets.",
        "deploy_hooks.",
    ];
    let mut wrong = Vec::new();
    for entry in Registry::collect().entries() {
        let gives_access = access.iter().any(|area| entry.name.starts_with(area));
        let loses_data = entry.name.ends_with(".delete") || entry.name.ends_with(".remove");
        if (gives_access || loses_data) && entry.risk != Risk::Risky {
            wrong.push(entry.name);
        }
    }
    assert!(wrong.is_empty(), "these must be Risk::Risky: {wrong:#?}");
}

struct Route {
    method: String,
    path: String,
    /// The permission of its action. Empty for reading.
    permission: Option<String>,
    body: Value,
}

impl Route {
    /// Everyone may change their own account, and no role gives more than that.
    fn is_own_account(&self) -> bool {
        self.path.starts_with("/me/") || self.path == "/me" && self.method != "GET"
    }

    /// Everyone may also make some things for themselves, such as an API key that can do no more
    /// than they can. Changing somebody else's names its ID, so that is still tested.
    fn makes_own(&self) -> bool {
        self.permission.as_ref().is_some_and(|permission| permission.starts_with("me."))
            && !self.path.contains('{')
    }

    fn is_open(&self) -> bool {
        self.method == "GET" && OPEN.iter().any(|open| self.path.starts_with(open))
    }
}

struct Routes {
    all: Vec<Route>,
    api: Value,
    /// The last word of a list's address, such as `projects`, and the ID of one thing in it.
    ids: BTreeMap<String, String>,
}

impl Routes {
    /// Every route that is built and does not have a rule of its own in `guard::EXEMPT`.
    fn new() -> Self {
        let api = serde_json::to_value(podnest_api::description()).unwrap();
        let mut all = Vec::new();
        for (path, item) in api["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                let permission = operation["x-podnest-permission"].as_str().map(str::to_owned);
                let planned = operation["x-podnest-planned"] == true;
                if planned || (method != "get" && permission.is_none()) {
                    continue;
                }
                let content = &operation["requestBody"]["content"]["application/json"];
                let body = content["schema"].clone();
                all.push(Route {
                    method: method.to_uppercase(),
                    path: path.clone(),
                    permission,
                    body,
                });
            }
        }
        Self { all, api, ids: BTreeMap::new() }
    }

    /// `GET /projects/prj_1`. A thing that could not be made gets an ID that nothing has.
    fn line(&self, route: &Route) -> String {
        let mut path = String::new();
        let mut before = "";
        for part in route.path.split('/').skip(1) {
            path.push('/');
            if part.starts_with('{') {
                path.push_str(self.ids.get(before).map_or("nothing", String::as_str));
            } else {
                path.push_str(part);
                before = part;
            }
        }
        format!("{} {path}", route.method)
    }

    fn body(&self, route: &Route) -> Value {
        if route.body.is_null() {
            return Value::Null;
        }
        let mut body = self.example("", &route.body);
        let fields = body.as_object_mut().unwrap();
        // What the description cannot say.
        match (&*route.method, &*route.path) {
            ("POST", "/services") => {
                fields.insert("kind".into(), json!("app"));
                let source = json!({ "kind": "github", "repo": "someone/shop" });
                fields.insert("source".into(), source);
            }
            // It has a value or a place in a secret store.
            ("POST", "/services/{id}/env-vars") => {
                fields.insert("value".into(), json!(SECRET));
            }
            // Without a team, every team may use it.
            ("POST", "/servers") => {
                fields.insert("team_id".into(), json!(self.ids["teams"]));
            }
            ("POST" | "PATCH", "/limits" | "/limits/{id}") => {
                fields.insert("services_max".into(), json!(9));
            }
            _ => {}
        }
        body
    }

    /// The smallest value that fits the schema.
    fn example(&self, name: &str, schema: &Value) -> Value {
        if let Some(link) = schema["$ref"].as_str() {
            let schema = &self.api["components"]["schemas"][link.rsplit('/').next().unwrap()];
            return self.example(name, schema);
        }
        let id = |list: &str| json!(self.ids.get(list).map_or("nothing", String::as_str));
        match name {
            "role_id" => return json!(ROLE_MEMBER),
            "scope_type" => return json!("team"),
            "scope_id" => return id("teams"),
            "email" => return json!("new@example.com"),
            "permissions" => return json!(["projects.read"]),
            "value" => return json!(SECRET),
            _ => {}
        }
        if let Some(thing) = name.strip_suffix("_id") {
            return id(&format!("{}s", thing.replace('_', "-")));
        }
        if let Some(first) = schema["enum"].get(0) {
            return first.clone();
        }
        for choice in ["oneOf", "anyOf", "allOf"] {
            if let Some(first) = schema[choice].get(0) {
                return self.example(name, first);
            }
        }
        let kind = schema["type"].as_str().or_else(|| schema["type"][0].as_str());
        match kind {
            Some("string") => json!("Example"),
            Some("integer" | "number") => json!(1),
            Some("boolean") => json!(false),
            Some("array") => json!([]),
            _ => {
                let required = schema["required"].as_array().into_iter().flatten();
                let mut names: Vec<_> = required.filter_map(Value::as_str).collect();
                if names.is_empty() && schema["properties"]["name"].is_object() {
                    names.push("name");
                }
                let fields = names
                    .into_iter()
                    .map(|name| (name.to_owned(), self.example(name, &schema["properties"][name])));
                Value::Object(fields.collect())
            }
        }
    }

    /// Makes one of each thing, as the Owner. Several rounds, because a service needs a project.
    async fn fill(&mut self, web: &Web, team: &Team, owner: &str) {
        self.ids.insert("teams".into(), team.id.clone());
        self.ids.insert("users".into(), team.admin.id.clone());
        for _ in 0..4 {
            for index in 0..self.all.len() {
                let route = &self.all[index];
                let list = route.path.rsplit('/').next().unwrap().to_owned();
                let one = format!("/{list}/{{");
                let wanted = !self.ids.contains_key(&list)
                    && self.all.iter().any(|route| route.path.contains(&one));
                if !wanted || !["GET", "POST"].contains(&&*route.method) {
                    continue;
                }
                let answer = web.call(owner, &self.line(route), self.body(route)).await;
                if answer.status != 200 {
                    continue;
                }
                let answer = answer.json();
                // The rights of the person who is tested must stay.
                let mut items = answer["items"].as_array().into_iter().flatten();
                let found = match &*list {
                    "members" => items.find(|item| item["user_id"] == *team.admin.id),
                    "roles" => items.find(|item| item["built_in"] == false),
                    // Every team may use the server that Podnest runs on.
                    "servers" => items.find(|item| item["id"] != LOCAL_SERVER),
                    _ => items.next(),
                };
                let id = found.map_or(&answer["id"], |item| &item["id"]);
                if let Some(id) = id.as_str() {
                    self.ids.insert(list, id.to_owned());
                }
            }
        }
    }
}

/// The sign-ins have just begun. Otherwise some routes ask for a new one before they look at the
/// rights.
async fn filled(web: &Web, team: &Team) -> (Routes, String) {
    let owner = web.fresh_session(&team.owner).await;
    let mut routes = Routes::new();
    routes.fill(web, team, &owner).await;
    for list in ["projects", "environments", "services", "env-vars", "deploys"] {
        assert!(routes.ids.contains_key(list), "no {list} in {:?}", routes.ids);
    }
    for list in ["teams", "members", "roles", "invites", "limits"] {
        assert!(routes.ids.contains_key(list), "no {list} in {:?}", routes.ids);
    }
    (routes, owner)
}

/// What stops a change before the permission is looked at also stops the Owner. Then the data of
/// this test is too simple, and the answer says nothing about the permission.
async fn stops_everyone(web: &Web, owner: &str, line: &str, body: Value) -> bool {
    let answer = web.call(owner, &format!("{line}?plan=true"), body).await;
    [400, 404, 501].contains(&answer.status)
}

#[tokio::test]
async fn no_role_can_do_more_than_it_may_on_any_route() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let (routes, owner) = filled(&web, &team).await;
        let mut wrong = Vec::new();
        let mut refused = 0;
        for (role, person) in [(ROLE_MEMBER, &team.member), (ROLE_ADMIN, &team.admin)] {
            let cookie = web.fresh_session(person).await;
            for route in routes.all.iter().filter(|route| !route.is_own_account()) {
                let Some(permission) = &route.permission else { continue };
                if route.makes_own() {
                    continue;
                }
                let (line, body) = (routes.line(route), routes.body(route));
                if route.path.starts_with(SCIM) {
                    if web.call(&cookie, &line, body).await.status != 401 {
                        wrong.push(format!("{role} needs no token for {line}"));
                    }
                    continue;
                }
                if may(role, permission) {
                    let plan = format!("{line}?plan=true");
                    let answer = web.call(&cookie, &plan, body).await;
                    // It also needs `servers.mount`, which only the Owner of the install has.
                    if route.path.ends_with("/server-folders") {
                        assert!(answer.status == 403 && answer.text.contains("servers.mount"));
                    } else if [401, 403].contains(&answer.status) {
                        wrong.push(format!("{role} may not {line}: {}", answer.text));
                    }
                    continue;
                }
                let answer = web.call(&cookie, &line, body.clone()).await;
                if answer.status == 403 {
                    refused += 1;
                } else if answer.status < 400 || !stops_everyone(&web, &owner, &line, body).await {
                    wrong.push(format!("{role}: {line}: {} {}", answer.status, answer.text));
                } else {
                    println!("not tested as {role}: {line}: {}", answer.text);
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert!(refused > 25, "only {refused} were refused");

        // The audit log agrees: nothing but what a Member may do got through.
        for event in audit_events::Entity::find().all(db.read()).await.unwrap() {
            if event.actor_id.as_ref() == Some(&team.member.id) {
                assert!(event.action.ends_with(".refused"), "a Member did {}", event.action);
            }
        }
    })
    .await;
}

/// People see the record of what they tried themselves. It holds the ID that they sent.
fn without_own_records(text: &str, person: &str) -> String {
    let Ok(mut answer) = serde_json::from_str::<Value>(text) else { return text.to_owned() };
    if let Some(items) = answer["items"].as_array_mut() {
        items.retain(|item| item["actor_id"] != person);
    }
    answer.to_string()
}

#[tokio::test]
async fn another_team_a_stranger_and_whose_access_ended_reach_nothing_on_any_route() {
    both(|db| async move {
        let (web, team) = Web::with_team(db.clone()).await;
        let other = Team::add(&web.cx, "other").await;
        let (routes, owner) = filled(&web, &team).await;
        // Their session and their row in the team are still there.
        let tx = db.begin_write().await.unwrap();
        members::Entity::update_many()
            .col_expr(members::Column::EndsAt, Expr::value(web.cx.clock.now_ms()))
            .filter(members::Column::UserId.eq(&team.admin.id))
            .exec(&*tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let strangers = [
            ("other team", &other.owner, web.fresh_session(&other.owner).await),
            ("access ended", &team.admin, web.fresh_session(&team.admin).await),
        ];
        let mut wrong = Vec::new();
        for route in &routes.all {
            let (line, body) = (routes.line(route), routes.body(route));
            let answer = web.call("", &line, body.clone()).await;
            if answer.status != 401 && !route.is_open() {
                wrong.push(format!("signed out: {line}: {}", answer.status));
            }
            for (who, person, cookie) in &strangers {
                // They may delete their own account, and then the rest would prove nothing.
                if person.id == team.admin.id && route.is_own_account() && route.method != "GET" {
                    continue;
                }
                let answer = web.call(cookie, &line, body.clone()).await;
                if route.path.starts_with(SCIM) {
                    if answer.status != 401 {
                        wrong.push(format!("{who}: {line}: {}", answer.status));
                    }
                } else if route.is_own_account() {
                    // Changing one of the Owner's things, such as a session, would name its ID.
                    if route.path.contains('{') && answer.status < 400 {
                        wrong.push(format!("{who}, own: {line}: {}", answer.status));
                    }
                } else if route.permission.is_some() || route.path.contains('{') && !route.is_open()
                {
                    // "Not found", so that nobody learns what exists in another team.
                    let fine = answer.status == 404
                        || answer.status >= 400
                            && stops_everyone(&web, &owner, &line, body.clone()).await;
                    if !fine {
                        wrong.push(format!("{who}: {line}: {} {}", answer.status, answer.text));
                    }
                } else if let Some((list, _)) = {
                    let shown = without_own_records(&answer.text, &person.id);
                    let of_others = routes.ids.iter().filter(|(_, id)| **id != person.id);
                    of_others.into_iter().find(|(_, id)| shown.contains(&format!("\"{id}\"")))
                } {
                    wrong.push(format!("{who}: {line} shows {list}: {}", answer.text));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    })
    .await;
}

/// Also not to an Owner.
#[tokio::test]
async fn no_route_shows_a_saved_secret() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let (routes, owner) = filled(&web, &team).await;
        for route in routes.all.iter().filter(|route| route.method == "GET") {
            let line = routes.line(route);
            let answer = web.call(&owner, &line, Value::Null).await;
            assert!(answer.status < 500, "{line}: {} {}", answer.status, answer.text);
            assert!(!answer.text.contains(SECRET), "{line}: {}", answer.text);
            assert!(!answer.text.contains("token_hash"), "{line}: {}", answer.text);
        }
    })
    .await;
}

/// These three have no permission in the description, because it depends on the change.
#[tokio::test]
async fn a_member_cannot_undo_approve_or_reject_for_others() {
    both(|db| async move {
        let (web, team) = Web::with_team(db).await;
        let owner = web.session(&team.owner).await;
        let member = web.session(&team.member).await;
        let new = json!({ "team_id": team.id, "name": "Shop" });
        let made = web.call(&owner, "POST /projects", new).await.is(200);
        let undo = format!("POST /audit-events/{}/undo", made["audit_event_id"].as_str().unwrap());
        web.call(&member, &undo, Value::Null).await.fails(403, "forbidden");

        let project = made["id"].as_str().unwrap().to_owned();
        let ai =
            podnest_actions::Actor { kind: podnest_actions::ActorKind::Mcp, ..team.key.clone() };
        let delete = podnest_actions::areas::projects::DeleteProject { id: project.clone() };
        let outcome = podnest_actions::run(&web.cx, &ai, delete).await.unwrap();
        let podnest_actions::Outcome::Waiting { plan_id, .. } = outcome else {
            panic!("it did not wait")
        };
        for verb in ["approve", "reject"] {
            let line = format!("POST /plans/{plan_id}/{verb}");
            web.call("", &line, Value::Null).await.fails(401, "signed_out");
            web.call(&member, &line, Value::Null).await.fails(403, "forbidden");
        }
        web.call(&owner, &format!("GET /projects/{project}"), Value::Null).await.is(200);
    })
    .await;
}
