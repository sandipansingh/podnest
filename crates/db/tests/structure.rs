use std::collections::{BTreeMap, BTreeSet};

use podnest_db::{
    Db,
    entities::*,
    kinds::DeployState,
    sea_orm::{
        ActiveValue::Set, ColumnTrait, ColumnType, ConnectionTrait, DbBackend, EntityTrait,
        IdenStatic, Iterable, QueryFilter, Statement,
    },
    testing::{both, both_urls},
    values::{Json, Sealed},
};

/// Every table name in `docs/data-model.md`, read from the document itself.
fn tables() -> BTreeSet<String> {
    let mut tables = BTreeSet::new();
    let mut in_table = false;
    for line in include_str!("../../../docs/data-model.md").lines() {
        in_table = line.starts_with("| Table |") || (in_table && line.starts_with('|'));
        if in_table {
            let names = line.split('|').nth(1).unwrap_or_default();
            tables.extend(names.split('`').skip(1).step_by(2).map(str::to_owned));
        }
    }
    tables
}

/// The columns of a table and their types, in lower case. Empty if there is no such table.
async fn columns(db: &Db, table: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for store in [db.read(), db.usage()] {
        let sql = match store.get_database_backend() {
            DbBackend::Sqlite => format!("SELECT name, type FROM pragma_table_info('{table}')"),
            _ => format!(
                "SELECT column_name::text AS name, data_type::text AS type \
                 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = '{table}'"
            ),
        };
        let rows = store.query_all_raw(Statement::from_string(store.get_database_backend(), sql));
        for row in rows.await.unwrap() {
            let kind: String = row.try_get("", "type").unwrap();
            found.insert(row.try_get("", "name").unwrap(), kind.to_lowercase());
        }
    }
    found
}

#[tokio::test]
async fn every_table_in_the_data_model_exists() {
    let tables = tables();
    assert!(tables.len() > 40, "read only {tables:?}");
    both(|db| {
        let tables = &tables;
        async move {
            for table in tables {
                assert!(!columns(&db, table).await.is_empty(), "{table} is missing");
            }
        }
    })
    .await;
}

#[tokio::test]
async fn entities_match_their_tables() {
    let mut known = BTreeSet::new();
    macro_rules! remember {
        ($store:ident: $($table:ident),*) => { $(known.insert(stringify!($table).to_owned());)* };
    }
    podnest_db::each_table!(remember);
    assert_eq!(known, tables());

    both(|db| async move {
        macro_rules! compare {
            ($store:ident: $($table:ident),*) => {
                $(
                    let expected: BTreeMap<String, String> = $table::Column::iter()
                        .map(|column| {
                            let kind = match column.def().get_column_type() {
                                ColumnType::BigInteger => "bigint",
                                ColumnType::Boolean => "boolean",
                                _ => "text",
                            };
                            (column.as_str().to_owned(), kind.to_owned())
                        })
                        .collect();
                    assert_eq!(columns(&db, stringify!($table)).await, expected, stringify!($table));
                )*
            };
        }
        podnest_db::each_table!(compare);
    })
    .await;
}

#[tokio::test]
async fn every_foreign_key_has_an_index() {
    both(|db| async move {
        if db.read().get_database_backend() != DbBackend::Sqlite {
            return; // Both databases are made from the same text.
        }
        let sql = "SELECT t.name || '.' || f.\"from\" AS missing FROM sqlite_master t, \
                   pragma_foreign_key_list(t.name) f WHERE t.type = 'table' AND NOT EXISTS ( \
                   SELECT 1 FROM pragma_index_list(t.name) l, pragma_index_info(l.name) i \
                   WHERE i.seqno = 0 AND i.name = f.\"from\")";
        let rows = db.read().query_all_raw(Statement::from_string(DbBackend::Sqlite, sql)).await;
        let missing: Vec<String> =
            rows.unwrap().iter().map(|row| row.try_get("", "missing").unwrap()).collect();
        assert!(missing.is_empty(), "{missing:?}");
    })
    .await;
}

#[tokio::test]
async fn starting_twice_changes_nothing() {
    both_urls(async |url| {
        let first = Db::connect(&url).await.unwrap();
        add_team(&first, "team_1").await;
        let second = Db::connect(&url).await.unwrap();
        assert!(teams::Entity::find_by_id("team_1").one(second.read()).await.unwrap().is_some());
    })
    .await;
}

#[tokio::test]
async fn web_and_engine_can_start_at_once() {
    both_urls(async |url| {
        let starts = (0..4).map(|_| {
            let url = url.clone();
            tokio::spawn(async move { Db::connect(&url).await.map(|_| ()) })
        });
        for start in starts.collect::<Vec<_>>() {
            start.await.unwrap().unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn a_database_from_a_newer_podnest_is_refused() {
    both_urls(async |url| {
        let db = Db::connect(&url).await.unwrap();
        let tx = db.begin_write().await.unwrap();
        tx.execute_unprepared("INSERT INTO schema_versions (name) VALUES ('m9999_future')")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let error = Db::connect(&url).await.unwrap_err();
        assert!(error.public_message().contains("newer"), "{error}");
    })
    .await;
}

#[tokio::test]
async fn a_wrong_address_is_explained_without_its_password() {
    let error = Db::connect("mysql://root:hunter2@db/podnest").await.unwrap_err();
    assert_eq!(error.code(), "invalid");
    assert!(!format!("{error} {error:?}").contains("hunter2"));
}

#[tokio::test]
async fn audit_records_cannot_be_changed_or_deleted() {
    both(|db| async move {
        let tx = db.begin_write().await.unwrap();
        audit_events::Entity::insert(audit_events::ActiveModel {
            id: Set("evt_1".into()),
            sequence: Set(1),
            actor_type: Set("person".into()),
            action: Set("projects.rename".into()),
            target_type: Set("project".into()),
            at: Set(5),
            previous_fingerprint: Set(String::new()),
            fingerprint: Set("abc".into()),
            ..Default::default()
        })
        .exec(&*tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        for sql in ["UPDATE audit_events SET action = 'x'", "DELETE FROM audit_events"] {
            let tx = db.begin_write().await.unwrap();
            assert!(tx.execute_unprepared(sql).await.is_err(), "{sql}");
        }
        let events = audit_events::Entity::find().all(db.read()).await.unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "projects.rename");
    })
    .await;
}

#[tokio::test]
async fn a_project_needs_a_real_team() {
    both(|db| async move {
        let tx = db.begin_write().await.unwrap();
        assert!(add_project(&*tx, "team_none").await.is_err());
        drop(tx);
        add_team(&db, "team_1").await;
        let tx = db.begin_write().await.unwrap();
        add_project(&*tx, "team_1").await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_person_joins_a_whole_team_only_once() {
    both(|db| async move {
        let tx = db.begin_write().await.unwrap();
        tx.execute_unprepared(
            "INSERT INTO teams (id, name, slug) VALUES ('team_1', 'A', 'a'); \
             INSERT INTO users (id, email, name) VALUES ('usr_1', 'a@example.com', 'A'); \
             INSERT INTO roles (id, name, permissions) VALUES ('role_1', 'Member', '[]'); \
             INSERT INTO members (id, team_id, user_id, role_id) \
                 VALUES ('mbr_1', 'team_1', 'usr_1', 'role_1');",
        )
        .await
        .unwrap();
        let again = "INSERT INTO members (id, team_id, user_id, role_id) \
                     VALUES ('mbr_2', 'team_1', 'usr_1', 'role_1')";
        assert!(tx.execute_unprepared(again).await.is_err());
    })
    .await;
}

/// A team with a role, two people sent by SCIM, and a group with both of them.
const SCIM: &str = "
    INSERT INTO teams (id, name, slug) VALUES ('team_1', 'A', 'a'), ('team_2', 'B', 'b');
    INSERT INTO roles (id, team_id, name, permissions) VALUES ('role_1', 'team_1', 'Tester', '[]');
    INSERT INTO users (id, email, name) VALUES
        ('usr_1', 'a@example.com', 'A'), ('usr_2', 'b@example.com', 'B');
    INSERT INTO scim_users (id, team_id, user_id, user_name, email) VALUES
        ('scu_1', 'team_1', 'usr_1', 'a@example.com', 'a@example.com'),
        ('scu_2', 'team_1', 'usr_2', 'b@example.com', 'b@example.com');
    INSERT INTO scim_groups (id, team_id, name, role_id) VALUES
        ('scg_1', 'team_1', 'Testers', 'role_1');
    INSERT INTO scim_group_members (id, group_id, scim_user_id) VALUES
        ('sgm_1', 'scg_1', 'scu_1'), ('sgm_2', 'scg_1', 'scu_2');";

#[tokio::test]
async fn scim_rows_go_with_what_they_belong_to() {
    both(|db| async move {
        let tx = db.begin_write().await.unwrap();
        tx.execute_unprepared(SCIM).await.unwrap();

        // Without its role a group stays, and gives its people nothing.
        tx.execute_unprepared("DELETE FROM roles WHERE id = 'role_1'").await.unwrap();
        let group = scim_groups::Entity::find().one(&*tx).await.unwrap().unwrap();
        assert_eq!(group.role_id, None);

        tx.execute_unprepared("DELETE FROM users WHERE id = 'usr_1'").await.unwrap();
        let people = scim_users::Entity::find().all(&*tx).await.unwrap();
        assert_eq!(people.iter().map(|row| &*row.id).collect::<Vec<_>>(), ["scu_2"]);
        let joined = scim_group_members::Entity::find().all(&*tx).await.unwrap();
        assert_eq!(joined.iter().map(|row| &*row.id).collect::<Vec<_>>(), ["sgm_2"]);

        // The team takes everything with it, but not the person's account.
        tx.execute_unprepared("DELETE FROM teams WHERE id = 'team_1'").await.unwrap();
        assert!(scim_users::Entity::find().one(&*tx).await.unwrap().is_none());
        assert!(scim_groups::Entity::find().one(&*tx).await.unwrap().is_none());
        assert!(scim_group_members::Entity::find().one(&*tx).await.unwrap().is_none());
        assert!(users::Entity::find_by_id("usr_2").one(&*tx).await.unwrap().is_some());
    })
    .await;
}

#[tokio::test]
async fn scim_names_are_unique_in_a_team_and_in_lower_case() {
    both(|db| async move {
        let add = |id: &str, team: &str, user: &str, name: &str| {
            format!(
                "INSERT INTO scim_users (id, team_id, user_id, user_name, email) \
                 VALUES ('{id}', '{team}', '{user}', '{name}', 'x@example.com')"
            )
        };
        let tx = db.begin_write().await.unwrap();
        tx.execute_unprepared(SCIM).await.unwrap();
        tx.execute_unprepared(&add("scu_3", "team_2", "usr_1", "a@example.com")).await.unwrap();
        // PostgreSQL ends a transaction at the first error, so each one gets its own.
        tx.commit().await.unwrap();
        for (user, name) in [("usr_2", "a@example.com"), ("usr_1", "c@example.com")] {
            let tx = db.begin_write().await.unwrap();
            let again = add("scu_4", "team_1", user, name);
            assert!(tx.execute_unprepared(&again).await.is_err(), "{again}");
        }
        let tx = db.begin_write().await.unwrap();
        assert!(tx.execute_unprepared(&add("scu_5", "team_2", "usr_2", "Bob")).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn json_choices_and_sealed_values_come_back_the_same() {
    both(|db| async move {
        let settings = serde_json::json!({ "port": 8080, "text": "🎉 \"$HOME\"\n" });
        add_team(&db, "team_1").await;
        let tx = db.begin_write().await.unwrap();
        add_project(&*tx, "team_1").await.unwrap();
        tx.execute_unprepared(
            "INSERT INTO environments (id, project_id, name, kind) \
                 VALUES ('env_1', 'prj_1', 'production', 'production'); \
             INSERT INTO servers (id, name, kind, status) VALUES ('srv_1', 'here', 'local', 'ok');",
        )
        .await
        .unwrap();
        services::Entity::insert(services::ActiveModel {
            id: Set("svc_1".into()),
            environment_id: Set("env_1".into()),
            server_id: Set("srv_1".into()),
            kind: Set(podnest_db::kinds::ServiceKind::App),
            name: Set("My Shop".into()),
            slug: Set("my-shop".into()),
            settings: Set(Json(settings.clone())),
            ..Default::default()
        })
        .exec(&*tx)
        .await
        .unwrap();
        deploys::Entity::insert(deploys::ActiveModel {
            id: Set("dep_1".into()),
            service_id: Set("svc_1".into()),
            number: Set(1),
            state: Set(DeployState::Queued),
            url_id: Set("k3x9q2mf7a".into()),
            trigger: Set(podnest_db::kinds::DeployTrigger::Push),
            env_sealed: Set(Some(Sealed::from("v1:abc".to_owned()))),
            ..Default::default()
        })
        .exec(&*tx)
        .await
        .unwrap();
        // A service can only point to a deploy that exists.
        tx.execute_unprepared("UPDATE services SET live_deploy_id = 'dep_1'").await.unwrap();
        tx.commit().await.unwrap();

        let service = services::Entity::find().one(db.read()).await.unwrap().unwrap();
        assert_eq!(service.settings.0, settings);
        assert_eq!(service.live_deploy_id.as_deref(), Some("dep_1"));
        let deploy = deploys::Entity::find()
            .filter(deploys::Column::State.eq(DeployState::Queued))
            .one(db.read())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(deploy.env_sealed.as_ref().unwrap().as_str(), "v1:abc");
        assert!(!format!("{deploy:?}").contains("v1:abc"));

        let tx = db.begin_write().await.unwrap();
        let wrong = "UPDATE services SET live_deploy_id = 'dep_none'";
        assert!(tx.execute_unprepared(wrong).await.is_err());
    })
    .await;
}

async fn add_team(db: &Db, id: &str) {
    let tx = db.begin_write().await.unwrap();
    teams::Entity::insert(teams::ActiveModel {
        id: Set(id.into()),
        name: Set("Team".into()),
        slug: Set(id.into()),
        ..Default::default()
    })
    .exec(&*tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn add_project(
    tx: &impl ConnectionTrait,
    team_id: &str,
) -> Result<(), podnest_db::sea_orm::DbErr> {
    projects::Entity::insert(projects::ActiveModel {
        id: Set("prj_1".into()),
        team_id: Set(team_id.into()),
        name: Set("Shop".into()),
        slug: Set("shop".into()),
        ..Default::default()
    })
    .exec(tx)
    .await
    .map(|_| ())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_sqlite_file_can_be_opened_by_many_at_once() {
    // Switching a new file to WAL is where they meet, so this needs many new files.
    for round in 0..40 {
        let folder = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}/podnest.db", folder.path().display());
        let starts = (0..8).map(|_| {
            let url = url.clone();
            tokio::spawn(async move { Db::connect(&url).await.map(|_| ()) })
        });
        for start in starts.collect::<Vec<_>>() {
            start.await.unwrap().unwrap_or_else(|error| panic!("round {round}: {error}"));
        }
    }
}

#[tokio::test]
async fn several_teams_may_wait_for_a_name_but_one_has_it() {
    both(|db| async move {
        let tx = db.begin_write().await.unwrap();
        tx.execute_unprepared(
            "INSERT INTO teams (id, name, slug) VALUES ('team_1', 'A', 'a'); \
             INSERT INTO projects (id, team_id, name, slug) VALUES ('prj_1', 'team_1', 'A', 'a'); \
             INSERT INTO environments (id, project_id, name, kind) \
                 VALUES ('env_1', 'prj_1', 'A', 'production'); \
             INSERT INTO servers (id, name, kind, status) VALUES ('srv_1', 'A', 'local', 'ready'); \
             INSERT INTO services (id, environment_id, server_id, kind, name, slug) \
                 VALUES ('svc_1', 'env_1', 'srv_1', 'app', 'A', 'a'); \
             INSERT INTO domains (id, service_id, host, path, port, redirect_to, headers, status) \
                 VALUES ('dom_1', 'svc_1', 'a.com', '/b', 80, 'b.com', '{\"C\":\"d\"}', 'active'), \
                        ('dom_2', 'svc_1', 'a.com', '/', NULL, NULL, '{}', 'waiting_for_dns');",
        )
        .await
        .unwrap();

        // The step makes the table again. It must keep every row as it was.
        let before = domains::Entity::find().all(&*tx).await.unwrap();
        let step = include_str!("../src/migrations/m0005_domain_claims.sql");
        tx.execute_unprepared(step).await.unwrap();
        // It also brings back the table of that time, so the later columns follow again.
        let step = include_str!("../src/migrations/m0013_domain_service.sql");
        tx.execute_unprepared(step).await.unwrap();
        let step = include_str!("../src/migrations/m0016_domain_off.sql");
        tx.execute_unprepared(step).await.unwrap();
        let step = include_str!("../src/migrations/m0018_domain_parts.sql");
        tx.execute_unprepared(step).await.unwrap();
        assert_eq!(domains::Entity::find().all(&*tx).await.unwrap(), before);
        assert_eq!(before.len(), 2);

        let second = "UPDATE domains SET status = 'active' WHERE id = 'dom_2'";
        assert!(tx.execute_unprepared(second).await.is_err());
    })
    .await;
}
