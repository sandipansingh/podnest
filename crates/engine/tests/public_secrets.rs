//! Secrets in the public pages of apps, with real containers.

mod world;

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use podnest_actions::areas::public_secrets::{Leak, Seen, SetPublicSecrets, seen};
use podnest_db::{
    entities::{alerts, deploys},
    kinds::AlertState,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Statement,
    },
    testing::both,
};
use podnest_engine::public_secrets::look;
use serde_json::json;
use world::{App, SITE, World, docker, run};

const PLAIN: &str = "sk_live_planted-in-a-script-1";
const QUOTED: &str = "planted \"with\" quotes \\ and <signs>";
const PACKED: &str = "planted-in-base64-with-a-user";

async fn on(world: &World, app: &App<'_>) {
    world.act(SetPublicSecrets { service_id: app.id.clone(), on: true }).await;
}

async fn minute(world: &World) {
    world.team.clock.advance(Duration::from_secs(60));
    look(&world.engine).await.unwrap();
    world.finish().await;
}

async fn saw(world: &World, app: &App<'_>) -> Option<Seen> {
    seen(world.cx.db.read(), &app.id).await.unwrap()
}

async fn open_alerts(world: &World) -> usize {
    let open = alerts::Entity::find()
        .filter(alerts::Column::State.eq(AlertState::Open))
        .filter(alerts::Column::Rule.eq("app.public_secret"));
    open.all(world.cx.db.read()).await.unwrap().len()
}

/// Everything in the database, as text.
async fn all_of_it(world: &World) -> String {
    let db = world.cx.db.read();
    let of = |text: &str| Statement::from_string(db.get_database_backend(), text.to_owned());
    let (tables, is_sqlite) = match db.get_database_backend() {
        podnest_db::sea_orm::DatabaseBackend::Sqlite => {
            ("SELECT name FROM sqlite_master WHERE type = 'table'", true)
        }
        _ => (
            "SELECT tablename::text AS name FROM pg_tables WHERE schemaname = current_schema()",
            false,
        ),
    };
    let mut all = String::new();
    for table in db.query_all_raw(of(tables)).await.unwrap() {
        let table: String = table.try_get("", "name").unwrap();
        if is_sqlite {
            let columns = format!("SELECT name FROM pragma_table_info('{table}')");
            for column in db.query_all_raw(of(&columns)).await.unwrap() {
                let column: String = column.try_get("", "name").unwrap();
                let values = format!("SELECT CAST(\"{column}\" AS TEXT) AS value FROM \"{table}\"");
                for row in db.query_all_raw(of(&values)).await.unwrap() {
                    let value: Option<String> = row.try_get("", "value").unwrap();
                    all.extend([value.unwrap_or_default(), "\n".to_owned()]);
                }
            }
        } else {
            let rows = format!("SELECT one::text AS value FROM \"{table}\" AS one");
            for row in db.query_all_raw(of(&rows)).await.unwrap() {
                all.extend([row.try_get::<String>("", "value").unwrap(), "\n".to_owned()]);
            }
        }
    }
    all
}

fn leak(name: &str, path: &str) -> Leak {
    Leak { name: name.to_owned(), path: path.to_owned() }
}

#[test]
fn a_secret_in_a_script_is_found_and_never_repeated() {
    run(both(|db| async move {
        let world = World::on(db).await;
        world.wants(json!(["app.*"])).await;
        let app = world.app("shop").await;
        for (name, value) in [("PLAIN", PLAIN), ("QUOTED", QUOTED), ("PACKED", PACKED)] {
            app.env(name, value).await;
        }
        app.env("UNUSED", "a-secret-that-stays-inside").await;
        let page = "<script type=module src='/assets/app.js?v=1'></script>\
                    <link rel=stylesheet href='/style.css'><script src='//cdn.test/x.js'></script>\
                    <script src='/gone.js'></script>";
        // Larger than what is read at once, so the others come with a second question.
        let large = format!("/*{}*/", "x".repeat(5_300_000));
        let script = format!("const a='{PLAIN}',b={}", serde_json::to_string(QUOTED).unwrap());
        let style = format!("/* {} */", STANDARD.encode(format!("me:{PACKED}")));
        let page = format!("<script src='/large.js'></script>{page}");
        app.push(&[
            ("Dockerfile", SITE),
            ("www/index.html", &page),
            ("www/large.js", &large),
            ("www/assets/app.js", &script),
            ("www/style.css", &style),
        ]);
        app.deploy().await;

        // Off, which is the default, nothing happens.
        minute(&world).await;
        assert_eq!((saw(&world, &app).await, open_alerts(&world).await), (None, 0));

        on(&world, &app).await;
        minute(&world).await;
        let found = saw(&world, &app).await.unwrap();
        let leaks = [
            leak("PACKED", "/style.css"),
            leak("PLAIN", "/assets/app.js"),
            leak("QUOTED", "/assets/app.js"),
        ];
        assert_eq!(found.leaks, leaks);
        // The page, the large one, the script and the style. The large one is cut, and one is gone.
        assert_eq!((found.files, found.left_out), (4, 2));
        assert_eq!(open_alerts(&world).await, 1);
        let told = world.told_of("app.public_secret").await;
        assert_eq!(told.len(), 1, "{told:?}");

        // It looks at each version once.
        minute(&world).await;
        assert_eq!(saw(&world, &app).await.unwrap(), found);
        assert_eq!(world.told_of("app.public_secret").await.len(), 1);
        // Jobs, alerts, messages, audit records and build logs are all in there.
        let all = all_of_it(&world).await;
        assert!(all.contains("/assets/app.js"), "the test reads the right database");
        for planted in ["planted", "sk_live", "cGxhbnRlZ"] {
            assert!(!all.contains(planted), "{planted}");
        }

        // The next version is clean.
        app.push_text("nothing to hide");
        app.deploy().await;
        minute(&world).await;
        assert_eq!(saw(&world, &app).await.unwrap().leaks, []);
        assert_eq!(open_alerts(&world).await, 0);
        assert_eq!(world.told_of("app.recovered").await.len(), 1);
    }));
}

/// Answers each request by hand: it sends visitors from `/` to `/en`, and from there nowhere else.
const MOVES: &str =
    "FROM busybox:1.37\nCOPY . /app\nCMD exec nc -lk -p $PORT -e sh /app/answer.sh\n";
const ANSWER: &str = r#"
read -r _ path _
while read -r line && [ "$line" != "$(printf '\r')" ]; do
    case "$line" in Host:*) host=$(echo "${line#Host: }" | tr -d '\r') ;; esac
done
case "$path" in
/) printf 'HTTP/1.1 307 Moved\r\nLocation: https://%s/en\r\n\r\n' "$host" ;;
/en) printf 'HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n<b>'"'"'s\r\n%x\r\n%s\r\n0\r\n\r\n' "${#KEY}" "$KEY" ;;
*) printf 'HTTP/1.1 500 No\r\n\r\n' ;;
esac
"#;

#[test]
fn a_page_behind_a_redirect_is_read_and_one_that_is_away_is_asked_again() {
    run(async {
        let world = World::new().await;
        let app = world.app("shop").await;
        app.env("KEY", PLAIN).await;
        // The check of a new version follows a redirect itself.
        app.set("health_path", json!("/en")).await;
        app.push(&[("Dockerfile", MOVES), ("answer.sh", ANSWER)]);
        app.deploy().await;
        on(&world, &app).await;
        minute(&world).await;
        let found = saw(&world, &app).await.unwrap();
        assert_eq!((found.files, &found.leaks[..]), (1, &[leak("KEY", "/en")][..]));

        // It hangs, so there is no page. After a few tries, this version is left alone.
        let other = world.app("other").await;
        other.env("KEY", PLAIN).await;
        other.push_text("one");
        let live = other.deploy().await.id;
        docker(&["kill", "-s", "STOP", &live]);
        on(&world, &other).await;
        for tries in [1, 2, 3, 3] {
            minute(&world).await;
            let found = saw(&world, &other).await.unwrap();
            assert_eq!((found.files, found.tries), (0, tries));
        }
        assert_eq!(open_alerts(&world).await, 1, "only the first one");

        // Its env vars cannot be opened, which is an error. It counts, and the next app has its turn.
        let broken = world.app("broken").await;
        broken.env("KEY", PLAIN).await;
        broken.push_text("one");
        let broken_live = broken.deploy().await.id;
        let tx = world.cx.db.begin_write().await.unwrap();
        let sealed = Some(world.cx.secrets.seal(b"x", "elsewhere").unwrap().into());
        let row = deploys::ActiveModel {
            id: Set(broken_live),
            env_sealed: Set(sealed),
            ..Default::default()
        };
        deploys::Entity::update(row).exec(&*tx).await.unwrap();
        tx.commit().await.unwrap();
        let last = world.app("last").await;
        last.push_text("one");
        last.deploy().await;
        on(&world, &broken).await;
        on(&world, &last).await;
        minute(&world).await;
        assert_eq!(saw(&world, &broken).await.unwrap().tries, 1);
        minute(&world).await;
        assert_eq!(saw(&world, &last).await.unwrap().files, 1);
    });
}
