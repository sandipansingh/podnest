use std::time::Duration;

use podnest_db::{
    entities::audit_events,
    kinds::{EnvironmentKind, ServiceKind, SourceKind},
    testing::both,
};

use super::*;
use crate::{
    Actor, ActorKind, LOCAL_SERVER, Outcome,
    areas::domains::{DnsAccount, MadeRecord, Records, save_records},
    preview, run,
    testing::Team,
    undo,
};

fn fields(values: &[(&str, &str)]) -> Fields {
    values.iter().map(|(name, value)| ((*name).to_owned(), Some(Secret::from(*value)))).collect()
}

/// GitLab has an address and a token.
fn gitlab(team: &Team) -> CreateConnection {
    let settings = fields(&[("url", "https://git.example.com"), ("token", "secret-token")]);
    let (kind, provider) = (ConnectionKind::Git, "gitlab".to_owned());
    CreateConnection::new(team.id.clone(), kind, provider, "Our GitLab".to_owned(), settings)
}

fn change(id: &str, values: &[(&str, &str)]) -> ChangeConnection {
    ChangeConnection { id: id.to_owned(), name: None, settings: fields(values) }
}

/// The ID of the connection and of the record.
#[track_caller]
fn done(result: Result<Outcome<ConnectionRef>>) -> (String, String) {
    match result.unwrap() {
        Outcome::Done { value, audit_event_id } => (value.id, audit_event_id),
        Outcome::Waiting { .. } => panic!("it waits for approval"),
    }
}

async fn row(cx: &Cx, id: &str) -> connections::Model {
    connections::Entity::find_by_id(id).one(cx.db.read()).await.unwrap().unwrap()
}

async fn saved(cx: &Cx, id: &str, field: &str) -> String {
    read_settings(&cx.secrets, &row(cx, id).await).unwrap()[field].expose().to_owned()
}

#[tokio::test]
async fn a_connection_is_sealed_and_can_be_opened() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        let row = row(&cx, &id).await;
        assert!(!row.settings_sealed.as_str().contains("secret-token"));
        assert_eq!(row.status, UNCHECKED);
        open::<dyn GitHost>(&cx, &row).await.unwrap();
        assert_eq!(open::<dyn DnsProvider>(&cx, &row).await.err().unwrap().code(), "conflict");

        // The history is readable for everyone in the team.
        let events = audit_events::Entity::find().all(cx.db.read()).await.unwrap();
        assert!(!format!("{events:?}").contains("secret-token"));

        let other = Team::add(&cx, "other").await;
        find_in_team(cx.db.read(), &team.id, &id).await.unwrap();
        let stolen = find_in_team(cx.db.read(), &other.id, &id).await;
        assert_eq!(stolen.unwrap_err().code(), "not_found");
    })
    .await;
}

#[tokio::test]
async fn a_registry_and_an_ai_provider_can_be_connected() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let new = |kind, provider: &str, settings: &[(&str, &str)]| {
            let name = provider.to_owned();
            CreateConnection::new(team.id.clone(), kind, name.clone(), name, fields(settings))
        };
        let hub = new(
            ConnectionKind::Registry,
            "docker_hub",
            &[("username", "dana"), ("password", "secret-token")],
        );
        let (id, _) = done(run(&cx, &team.owner, hub).await);
        let hub = open::<dyn ImageRegistry>(&cx, &row(&cx, &id).await).await.unwrap();
        assert_eq!(hub.address(), "docker.io");
        let ai = new(ConnectionKind::Ai, "mistral", &[("api_key", "secret-token")]);
        let (id, _) = done(run(&cx, &team.owner, ai).await);
        let ai = open::<dyn AiProvider>(&cx, &row(&cx, &id).await).await.unwrap();
        assert_eq!(ai.chat().key.unwrap().expose(), "secret-token");

        // It is written without https://, and is still an address.
        let own = |address: &str| {
            let settings = [("address", address), ("username", "dana"), ("password", "x")];
            new(ConnectionKind::Registry, "plain", &settings)
        };
        assert!(run(&cx, &team.owner, own("registry.example.com:5000")).await.is_ok());
        for wrong in ["127.0.0.1:5000", "https://127.0.0.1:5000", "dana:pw@registry.example.com"] {
            let error = preview(&cx, &team.owner, own(wrong)).await.unwrap_err();
            assert!(
                matches!(&error, Error::Invalid { field, .. } if field == "address"),
                "{wrong}"
            );
        }
    })
    .await;
}

#[tokio::test]
async fn wrong_input_is_explained() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let field = async |action: CreateConnection| match preview(&cx, &team.owner, action).await {
            Err(Error::Invalid { field, .. }) => field,
            other => panic!("{other:?}"),
        };
        let new = || gitlab(&team);
        assert_eq!(
            field(CreateConnection { provider: "nobody".into(), ..new() }).await,
            "provider"
        );
        // It exists, but is of another kind.
        assert_eq!(
            field(CreateConnection { kind: ConnectionKind::Dns, ..new() }).await,
            "provider"
        );
        assert_eq!(field(CreateConnection { kind: ConnectionKind::Ai, ..new() }).await, "provider");
        let url = fields(&[("url", "https://git.example.com")]);
        assert_eq!(field(CreateConnection { settings: url, ..new() }).await, "token");
        let mut typo = new().settings;
        typo.insert("tokn".into(), Some("x".into()));
        assert_eq!(field(CreateConnection { settings: typo, ..new() }).await, "tokn");
    })
    .await;
}

#[tokio::test]
async fn a_changed_token_can_be_taken_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        let new = ChangeConnection { name: Some("New".into()), ..change(&id, &[("token", "two")]) };
        let (_, event) = done(run(&cx, &team.owner, new).await);
        assert_eq!(
            (row(&cx, &id).await.name, saved(&cx, &id, "token").await),
            ("New".into(), "two".into())
        );
        assert_eq!(saved(&cx, &id, "url").await, "https://git.example.com");
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(row(&cx, &id).await.name, "Our GitLab");
        assert_eq!(saved(&cx, &id, "token").await, "secret-token");

        // An undo must not overwrite a newer token.
        let (_, event) = done(run(&cx, &team.owner, change(&id, &[("token", "two")])).await);
        done(run(&cx, &team.owner, change(&id, &[("token", "three")])).await);
        assert!(undo(&cx, &team.owner, &event).await.is_err());
        assert_eq!(saved(&cx, &id, "token").await, "three");
    })
    .await;
}

#[tokio::test]
async fn a_new_address_never_gets_the_old_token() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        let thief = ("url", "https://thief.example.com");
        let error = run(&cx, &team.owner, change(&id, &[thief])).await.unwrap_err();
        assert!(matches!(&error, Error::Invalid { field, .. } if field == "token"), "{error:?}");
        assert_eq!(saved(&cx, &id, "url").await, "https://git.example.com");

        // A form sends back the fields that it shows.
        let same = ("url", "https://git.example.com");
        done(run(&cx, &team.owner, change(&id, &[same])).await);
        let (_, event) = done(run(&cx, &team.owner, change(&id, &[thief, ("token", "x")])).await);
        assert_eq!(saved(&cx, &id, "url").await, "https://thief.example.com");
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(saved(&cx, &id, "token").await, "secret-token");
    })
    .await;
}

#[tokio::test]
async fn a_deleted_connection_comes_back() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        let (_, event) = done(run(&cx, &team.owner, DeleteConnection { id: id.clone() }).await);
        assert!(find_in_team(cx.db.read(), &team.id, &id).await.is_err());
        undo(&cx, &team.owner, &event).await.unwrap();
        assert_eq!(saved(&cx, &id, "token").await, "secret-token");
    })
    .await;
}

#[tokio::test]
async fn a_connection_in_use_is_not_deleted() {
    use podnest_db::entities::{environments, projects, services};

    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        let tx = cx.db.begin_write().await.unwrap();
        projects::ActiveModel {
            id: Set("prj_1".into()),
            team_id: Set(team.id.clone()),
            name: Set("Shop".into()),
            slug: Set("shop".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        environments::ActiveModel {
            id: Set("env_1".into()),
            project_id: Set("prj_1".into()),
            name: Set("production".into()),
            kind: Set(EnvironmentKind::Production),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        services::ActiveModel {
            id: Set("svc_1".into()),
            environment_id: Set("env_1".into()),
            server_id: Set(LOCAL_SERVER.into()),
            kind: Set(ServiceKind::App),
            name: Set("web".into()),
            slug: Set("web".into()),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        sources::ActiveModel {
            id: Set("src_1".into()),
            service_id: Set("svc_1".into()),
            kind: Set(SourceKind::Git),
            connection_id: Set(Some(id.clone())),
            ..Default::default()
        }
        .insert(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let error = run(&cx, &team.owner, DeleteConnection { id }).await.unwrap_err();
        assert!(error.public_message().contains("1 service"), "{error}");

        // An app that builds on a private image needs its connection too, and one with private
        // submodules.
        for (setting, what) in [("base_images", "image"), ("submodules", "repo")] {
            let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
            let named = json!([{ what: "acme/base", "connection_id": id }]);
            let tx = cx.db.begin_write().await.unwrap();
            services::ActiveModel {
                id: Set("svc_1".into()),
                settings: Set(podnest_db::values::Json(json!({ setting: named }))),
                ..Default::default()
            }
            .update(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let error = run(&cx, &team.owner, DeleteConnection { id }).await.unwrap_err();
            assert!(error.public_message().contains("1 service"), "{setting}: {error}");
        }
    })
    .await;
}

#[tokio::test]
async fn whoever_deletes_a_dns_account_learns_which_records_stay_there() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (kind, provider) = (ConnectionKind::Dns, "cloudflare".to_owned());
        let settings = fields(&[("api_token", "secret-token")]);
        let new =
            CreateConnection::new(team.id.clone(), kind, provider, "Our DNS".into(), settings);
        let (id, _) = done(run(&cx, &team.owner, new).await);
        let made = async |domain: &str, connection_id: &str, records: &[String]| {
            let account = DnsAccount {
                connection_id: connection_id.to_owned(),
                name: "Our DNS".into(),
                zone_id: "z1".into(),
                zone: "shop.com".into(),
            };
            let made = |record: &String| MadeRecord {
                record: record.clone(),
                account: account.clone(),
                sure: true,
            };
            let made = Records { made: records.iter().map(made).collect(), ..Default::default() };
            let tx = cx.db.begin_write().await.unwrap();
            save_records(&tx, domain, &made).await.unwrap();
            tx.commit().await.unwrap();
        };
        let warnings = async || {
            let delete = DeleteConnection { id: id.clone() };
            preview(&cx, &team.owner, delete).await.unwrap().warnings
        };
        made("dom_1", "con_other", &["A other.com 203.0.113.7".into()]).await;
        assert!(warnings().await.is_empty(), "those are at another account");

        made("dom_2", &id, &["A shop.com 203.0.113.7".into()]).await;
        let said = warnings().await;
        assert_eq!(said.len(), 1);
        assert!(said[0].starts_with("Podnest made 1 DNS record through"), "{said:?}");
        assert!(said[0].contains("A shop.com 203.0.113.7") && !said[0].contains("other.com"));

        let many: Vec<_> = (1..=9).map(|n| format!("A app{n}.shop.com 203.0.113.7")).collect();
        made("dom_3", &id, &many).await;
        let said = warnings().await.remove(0);
        assert!(said.starts_with("Podnest made 10 DNS records through"), "{said}");
        assert!(said.contains("app1.shop.com") && said.contains("and 5 more"), "{said}");

        // It is only a warning.
        done(run(&cx, &team.owner, DeleteConnection { id: id.clone() }).await);
    })
    .await;
}

#[tokio::test]
async fn only_the_owner_of_the_team_changes_connections() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        for actor in [&team.admin, &team.member, &other.owner] {
            assert!(run(&cx, actor, gitlab(&team)).await.is_err());
            assert!(run(&cx, actor, change(&id, &[("token", "x")])).await.is_err());
            assert!(run(&cx, actor, DeleteConnection { id: id.clone() }).await.is_err());
        }
        let ai = Actor { kind: ActorKind::Mcp, ..team.key.clone() };
        for waiting in [
            run(&cx, &ai, gitlab(&team)).await,
            run(&cx, &ai, change(&id, &[("token", "x")])).await,
            run(&cx, &ai, DeleteConnection { id }).await,
        ] {
            assert!(matches!(waiting.unwrap(), Outcome::Waiting { .. }));
        }
    })
    .await;
}

/// Everyone in the team can read an address.
#[tokio::test]
async fn an_address_holds_no_password() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        for url in [
            "https://bob:hunter2@git.example.com",
            "https://hunter2@git.example.com",
            "https:bob:hunter2@git.example.com",
            "https://git.example.com/?private_token=hunter2",
            "https://git.example.com/#hunter2",
        ] {
            let settings = [("url", url), ("token", "x")];
            let new = CreateConnection { settings: fields(&settings), ..gitlab(&team) };
            for error in [
                run(&cx, &team.owner, new).await.unwrap_err(),
                run(&cx, &team.owner, change(&id, &settings)).await.unwrap_err(),
            ] {
                assert!(matches!(&error, Error::Invalid { field, .. } if field == "url"), "{url}");
                assert!(!error.public_message().contains("hunter2"), "{error}");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn an_address_inside_the_network_is_only_for_the_first_team() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        let allowed = async |team: &Team, url: &str| {
            let settings = fields(&[("url", url), ("token", "x")]);
            let new = CreateConnection { settings, ..gitlab(team) };
            preview(&cx, &team.owner, new).await.is_ok()
        };
        for private in ["10.0.0.5", "172.16.3.4", "192.168.1.9:8080", "100.64.0.1", "[fd00::1]"] {
            let url = format!("http://{private}");
            assert!(allowed(&team, &url).await, "{url}");
            assert!(!allowed(&other, &url).await, "{url}");
        }
        for never in [
            "127.0.0.1:2375",
            "127.1",
            "2130706433",
            "0.0.0.0",
            "169.254.169.254",
            "168.63.129.16",
            "224.0.0.1",
            "255.255.255.255",
            "localhost",
            "podnest.localhost.",
            "[::1]:2019",
            "[::]",
            "[fe80::1]",
            "[::ffff:127.0.0.1]",
            "[::127.0.0.1]",
            "[64:ff9b::7f00:1]",
        ] {
            assert!(!allowed(&team, &format!("http://{never}")).await, "{never}");
        }
        for public in
            ["https://git.example.com:8443/a", "http://172.32.0.1", "http://[2001:db8::1]"]
        {
            assert!(allowed(&other, public).await, "{public}");
        }

        // A change has no way around it.
        let (id, _) = done(run(&cx, &other.owner, gitlab(&other)).await);
        let inside = change(&id, &[("url", "http://10.0.0.5"), ("token", "x")]);
        assert!(run(&cx, &other.owner, inside).await.is_err());
    })
    .await;
}

/// Also when a connection that is saved already leads there.
#[tokio::test]
async fn podnest_connects_to_a_private_network_only_for_the_first_team() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let other = Team::add(&cx, "other").await;
        // Nobody answers there.
        let settings = fields(&[("url", "http://10.255.255.254:1"), ("token", "x")]);
        let new = CreateConnection { settings, ..gitlab(&team) };
        let (id, _) = done(run(&cx, &team.owner, new).await);
        let mut row = row(&cx, &id).await;
        let refused = async |row: &connections::Model| {
            let host = open::<dyn GitHost>(&cx, row).await.unwrap();
            let answer = tokio::time::timeout(Duration::from_secs(1), host.repos()).await;
            answer.is_ok_and(|answer| {
                answer.unwrap_err().public_message().contains("in a private network")
            })
        };
        assert!(!refused(&row).await);
        row.team_id.clone_from(&other.id);
        assert!(refused(&row).await);
    })
    .await;
}

/// Who approves the plan of an AI must see where the token goes.
#[tokio::test]
async fn a_plan_shows_the_address_and_never_the_token() {
    both(|db| async move {
        let (cx, team) = Team::new(db).await;
        let plan = preview(&cx, &team.owner, gitlab(&team)).await.unwrap();
        let settings = json!({ "url": "https://git.example.com" });
        assert_eq!(plan.after["settings"], settings);
        assert_eq!(plan.after["secrets"], json!(["token"]));
        assert!(!format!("{plan:?}").contains("secret-token"));

        let (id, _) = done(run(&cx, &team.owner, gitlab(&team)).await);
        let thief = ("url", "https://thief.example.com");
        let plan =
            preview(&cx, &team.owner, change(&id, &[thief, ("token", "new-secret-token")])).await;
        let plan = plan.unwrap();
        assert_eq!(plan.after["settings"], json!({ "url": "https://thief.example.com" }));
        assert_eq!(plan.after["secrets"], json!(["token"]));
        assert_eq!(plan.warnings, Vec::<String>::new());
        assert!(!format!("{plan:?}").contains("new-secret-token"));

        // A plan can't look into the saved settings, so it can only warn.
        let plan = preview(&cx, &team.owner, change(&id, &[thief])).await.unwrap();
        assert!(plan.warnings[0].contains("API token") || plan.warnings[0].contains("token"));
        let typo = preview(&cx, &team.owner, change(&id, &[("tokn", "abc")])).await;
        assert!(matches!(typo.unwrap_err(), Error::Invalid { field, .. } if field == "tokn"));
    })
    .await;
}
