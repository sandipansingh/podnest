//! Saves requests and counts them, with a limit for everything that visitors can make grow.

use std::collections::{BTreeMap, BTreeSet, HashSet, btree_map::Entry};

use anyhow::Context;
use podnest_actions::areas::request_logs::{
    BROWSER, COUNTRY, DAY_MS, ERRORS, KEEP_COUNTS_DAYS, KEEP_REQUESTS, KEEP_REQUESTS_DAYS, PAGE,
    REFERRER, REQUESTS, VIEWS, VISITORS, all_on, all_with_skips, forget, skips,
};
use podnest_core::Result;
use podnest_db::{
    Db,
    entities::{request_logs, services, visitor_counts, visitor_salts, visitors_seen},
    sea_orm::{
        ActiveValue::Set,
        ColumnTrait, DatabaseTransaction, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
        QuerySelect, SqliteTransactionMode, TransactionOptions, TransactionTrait,
        sea_query::{Alias, Expr, ExprTrait, OnConflict},
    },
};

use super::line::Line;

/// Different pages, or other names, of one app and day. The rest is counted together as `*`.
const NAMES_A_DAY: u64 = 1000;
/// When the day is over, only the most frequent names stay.
const NAMES_LATER: u64 = 100;
/// Visitors of one app and day. More are not counted.
const VISITORS_A_DAY: u64 = 100_000;
/// How many values a query may name at once.
const PART: usize = 500;

/// Starts a change that takes SQLite's write lock at once, because monitoring writes there too.
async fn begin(db: &Db) -> Result<DatabaseTransaction> {
    let options = TransactionOptions {
        sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
        ..Default::default()
    };
    Ok(db.usage().begin_with_options(options).await?)
}

/// Saves these lines and counts them. One that was saved before changes nothing.
pub(super) async fn save(db: &Db, lines: Vec<Line>) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let mut lines: BTreeMap<String, Line> =
        lines.into_iter().map(|line| (line.id(), line)).collect();
    let left_out = skips(db.read(), lines.values().map(|line| &*line.service)).await?;
    let tx = begin(db).await?;
    let ids: Vec<String> = lines.keys().cloned().collect();
    for part in ids.chunks(PART) {
        let known: Vec<String> = request_logs::Entity::find()
            .select_only()
            .column(request_logs::Column::Id)
            .filter(request_logs::Column::Id.is_in(part))
            .into_tuple()
            .all(&tx)
            .await?;
        known.iter().for_each(|id| drop(lines.remove(id)));
    }

    let mut counts: BTreeMap<(String, i64), Counts> = BTreeMap::new();
    let mut salts = BTreeMap::new();
    for line in lines.values() {
        let day = line.day();
        let count = counts.entry((line.service.clone(), day)).or_default();
        count.requests += 1;
        count.errors += i64::from(line.status >= 500);
        let skip = || {
            let of_app = left_out.get(&line.service);
            of_app.is_some_and(|skips| skips.skip(&line.path, &line.client))
        };
        if !line.is_view() || skip() {
            continue;
        }
        count.views += 1;
        let names = [
            (PAGE, Some(line.path.clone())),
            (REFERRER, line.referrer()),
            (BROWSER, Some(line.browser().to_owned())),
            (COUNTRY, line.country()),
        ];
        for (kind, name) in names {
            if let Some(name) = name {
                *count.names.entry(kind).or_default().entry(name).or_default() += 1;
            }
        }
        let salt = match salts.entry(day) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(salt(&tx, day).await?),
        };
        count.visitors.insert(line.visitor(salt));
    }
    for ((service_id, day), count) in counts {
        count.save(&tx, &service_id, day).await?;
    }

    let rows: Vec<_> = lines
        .into_iter()
        .map(|(id, line)| request_logs::ActiveModel {
            id: Set(id),
            deploy_id: Set(line.deploy_id()),
            at: Set(line.at()),
            status: Set(line.status),
            duration_ms: Set(line.duration_ms()),
            bytes: Set(line.size),
            country: Set(line.country()),
            service_id: Set(line.service),
            method: Set(line.method),
            path: Set(line.path),
        })
        .collect();
    for part in rows.chunks(PART) {
        request_logs::Entity::insert_many(part.to_vec()).exec_without_returning(&tx).await?;
    }
    Ok(tx.commit().await?)
}

/// What one batch adds to one app and day.
#[derive(Default)]
struct Counts {
    requests: i64,
    errors: i64,
    views: i64,
    visitors: BTreeSet<String>,
    names: BTreeMap<&'static str, BTreeMap<String, i64>>,
}

impl Counts {
    async fn save(self, tx: &DatabaseTransaction, service_id: &str, day: i64) -> Result<()> {
        let visitors = new_visitors(tx, service_id, day, self.visitors).await?;
        let mut rows = vec![
            (REQUESTS, String::new(), self.requests),
            (ERRORS, String::new(), self.errors),
            (VIEWS, String::new(), self.views),
            (VISITORS, String::new(), visitors),
        ];
        for (kind, names) in self.names {
            let names = with_limit(tx, service_id, day, kind, names).await?;
            rows.extend(names.into_iter().map(|(name, count)| (kind, name, count)));
        }
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|(_, _, count)| *count > 0)
            .map(|(kind, name, count)| visitor_counts::ActiveModel {
                service_id: Set(service_id.to_owned()),
                day: Set(day),
                kind: Set(kind.to_owned()),
                name: Set(name),
                count: Set(count),
            })
            .collect();
        use visitor_counts::Column::{Count, Day, Kind, Name, ServiceId};
        let sum = Expr::col((visitor_counts::Entity, Count))
            .add(Expr::col((Alias::new("excluded"), Count)));
        for part in rows.chunks(PART) {
            visitor_counts::Entity::insert_many(part.to_vec())
                .on_conflict(
                    OnConflict::columns([ServiceId, Day, Kind, Name])
                        .value(Count, sum.clone())
                        .to_owned(),
                )
                .exec_without_returning(tx)
                .await?;
        }
        Ok(())
    }
}

/// Counts the names that are new and too many as `*`, so that made-up addresses do not fill the
/// disk.
async fn with_limit(
    tx: &DatabaseTransaction,
    service_id: &str,
    day: i64,
    kind: &str,
    names: BTreeMap<String, i64>,
) -> Result<BTreeMap<String, i64>> {
    let of_day = visitor_counts::Entity::find()
        .filter(visitor_counts::Column::ServiceId.eq(service_id))
        .filter(visitor_counts::Column::Day.eq(day))
        .filter(visitor_counts::Column::Kind.eq(kind));
    let mut left = NAMES_A_DAY.saturating_sub(of_day.clone().count(tx).await?);
    let mut known = HashSet::new();
    let all: Vec<&String> = names.keys().collect();
    for part in all.chunks(PART) {
        let rows = of_day.clone().filter(visitor_counts::Column::Name.is_in(part.iter().copied()));
        known.extend(rows.all(tx).await?.into_iter().map(|row| row.name));
    }
    let mut result = BTreeMap::new();
    for (name, count) in names {
        let fits = known.contains(&name) || left > 0;
        if fits && !known.contains(&name) {
            left -= 1;
        }
        *result.entry(if fits { name } else { "*".to_owned() }).or_default() += count;
    }
    Ok(result)
}

/// Remembers these visitors for the day, and returns how many were not there before.
async fn new_visitors(
    tx: &DatabaseTransaction,
    service_id: &str,
    day: i64,
    mut visitors: BTreeSet<String>,
) -> Result<i64> {
    if visitors.is_empty() {
        return Ok(0);
    }
    let of_day = visitors_seen::Entity::find()
        .filter(visitors_seen::Column::ServiceId.eq(service_id))
        .filter(visitors_seen::Column::Day.eq(day));
    let all: Vec<String> = visitors.iter().cloned().collect();
    for part in all.chunks(PART) {
        let rows = of_day.clone().filter(visitors_seen::Column::Visitor.is_in(part));
        for row in rows.all(tx).await? {
            visitors.remove(&row.visitor);
        }
    }
    if visitors.is_empty() || of_day.count(tx).await? >= VISITORS_A_DAY {
        return Ok(0);
    }
    let rows: Vec<_> = visitors
        .into_iter()
        .map(|visitor| visitors_seen::ActiveModel {
            service_id: Set(service_id.to_owned()),
            day: Set(day),
            visitor: Set(visitor),
        })
        .collect();
    let new = rows.len() as i64;
    for part in rows.chunks(PART) {
        visitors_seen::Entity::insert_many(part.to_vec()).exec_without_returning(tx).await?;
    }
    Ok(new)
}

async fn salt(tx: &DatabaseTransaction, day: i64) -> Result<String> {
    if let Some(row) = visitor_salts::Entity::find_by_id(day).one(tx).await? {
        return Ok(row.salt);
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).context("no random numbers")?;
    let salt: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    // The reader of another server may save the first one of the day at the same moment.
    let row = visitor_salts::ActiveModel { day: Set(day), salt: Set(salt.clone()) };
    let first = OnConflict::column(visitor_salts::Column::Day).do_nothing().to_owned();
    visitor_salts::Entity::insert(row).on_conflict(first).exec_without_returning(tx).await?;
    let saved = visitor_salts::Entity::find_by_id(day).one(tx).await?;
    Ok(saved.map_or(salt, |row| row.salt))
}

/// Removes the oldest requests of an app that has too many.
pub(super) async fn shorten(db: &Db, service_id: &str, keep: u64) -> Result<()> {
    let first_too_many: Option<i64> = request_logs::Entity::find()
        .select_only()
        .column(request_logs::Column::At)
        .filter(request_logs::Column::ServiceId.eq(service_id))
        .order_by_desc(request_logs::Column::At)
        .offset(keep)
        .limit(1)
        .into_tuple()
        .one(db.usage())
        .await?;
    if let Some(at) = first_too_many {
        request_logs::Entity::delete_many()
            .filter(request_logs::Column::ServiceId.eq(service_id))
            .filter(request_logs::Column::At.lte(at))
            .exec(db.usage())
            .await?;
    }
    Ok(())
}

/// Removes what is too old, also of apps whose log is off or that are gone.
pub(super) async fn tidy(db: &Db, now_ms: i64) -> Result<()> {
    let (usage, today) = (db.usage(), now_ms.div_euclid(DAY_MS));
    request_logs::Entity::delete_many()
        .filter(request_logs::Column::At.lt(now_ms - KEEP_REQUESTS_DAYS * DAY_MS))
        .exec(usage)
        .await?;
    // A line that was written just before midnight may still come, so yesterday stays.
    visitors_seen::Entity::delete_many()
        .filter(visitors_seen::Column::Day.lt(today - 1))
        .exec(usage)
        .await?;
    visitor_salts::Entity::delete_many()
        .filter(visitor_salts::Column::Day.lt(today - 1))
        .exec(usage)
        .await?;
    visitor_counts::Entity::delete_many()
        .filter(visitor_counts::Column::Day.lte(today - KEEP_COUNTS_DAYS))
        .exec(usage)
        .await?;

    let services: Vec<String> = request_logs::Entity::find()
        .select_only()
        .column(request_logs::Column::ServiceId)
        .distinct()
        .into_tuple()
        .all(usage)
        .await?;
    for service_id in services {
        shorten(db, &service_id, KEEP_REQUESTS).await?;
    }
    keep_frequent_names(db, today, NAMES_LATER).await
}

/// Removes everything about services that were deleted for good. One in the bin keeps it.
pub(super) async fn forget_deleted(db: &Db) -> Result<()> {
    let usage = db.usage();
    let mut set = all_with_skips(db.read()).await?;
    set.extend(all_on(db.read()).await?);
    let mut gone = set.clone();
    // Each saved request was counted too, so the counts name every service.
    let counted = visitor_counts::Entity::find()
        .select_only()
        .column(visitor_counts::Column::ServiceId)
        .distinct()
        .into_tuple::<String>();
    gone.extend(counted.all(usage).await?);
    let all: Vec<String> = gone.iter().cloned().collect();
    for part in all.chunks(PART) {
        let there = services::Entity::find()
            .select_only()
            .column(services::Column::Id)
            .filter(services::Column::Id.is_in(part))
            .into_tuple::<String>();
        for id in there.all(db.read()).await? {
            gone.remove(&id);
        }
    }
    for id in &gone {
        if set.contains(id) {
            let tx = db.begin_write().await?;
            forget(&tx, id).await?;
            tx.commit().await?;
        }
        // The counts go last, because they are how the rest is found again after a crash.
        request_logs::Entity::delete_many()
            .filter(request_logs::Column::ServiceId.eq(id))
            .exec(usage)
            .await?;
        visitors_seen::Entity::delete_many()
            .filter(visitors_seen::Column::ServiceId.eq(id))
            .exec(usage)
            .await?;
        visitor_counts::Entity::delete_many()
            .filter(visitor_counts::Column::ServiceId.eq(id))
            .exec(usage)
            .await?;
    }
    Ok(())
}

async fn keep_frequent_names(db: &Db, today: i64, keep: u64) -> Result<()> {
    use visitor_counts::Column::{Count, Day, Kind, Name, ServiceId};
    let long: Vec<(String, i64, String)> = visitor_counts::Entity::find()
        .select_only()
        .columns([ServiceId, Day, Kind])
        .filter(Day.lt(today - 1))
        .group_by(ServiceId)
        .group_by(Day)
        .group_by(Kind)
        .having(Name.count().gt(keep as i64))
        .into_tuple()
        .all(db.usage())
        .await?;
    for (service_id, day, kind) in long {
        let of_day = || ServiceId.eq(&service_id).and(Day.eq(day)).and(Kind.eq(&kind));
        let names: Vec<String> = visitor_counts::Entity::find()
            .select_only()
            .column(Name)
            .filter(of_day())
            .order_by_desc(Count)
            .order_by_asc(Name)
            .limit(keep)
            .into_tuple()
            .all(db.usage())
            .await?;
        visitor_counts::Entity::delete_many()
            .filter(of_day())
            .filter(Name.is_not_in(names))
            .exec(db.usage())
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use podnest_actions::{
        Cx, LOCAL_SERVER, Outcome,
        areas::{
            projects::CreateProject,
            request_logs::{SetRequestLogs, SetVisitorSkips, Skips},
        },
        run,
        testing::Team,
    };
    use podnest_db::{entities::environments, kinds::ServiceKind, testing::both};
    use serde_json::{Value, json};

    use super::{
        super::line::tests::{line, text},
        *,
    };

    const DAY: i64 = 1_798_675_200 / 86_400;

    async fn counts(db: &Db) -> BTreeMap<String, i64> {
        let rows = visitor_counts::Entity::find().all(db.usage()).await.unwrap();
        rows.iter()
            .map(|row| (format!("{} {} {}", row.day - DAY, row.kind, row.name), row.count))
            .collect()
    }

    fn many(changes: impl IntoIterator<Item = Value>) -> Vec<Line> {
        changes.into_iter().map(line).collect()
    }

    #[tokio::test]
    async fn requests_are_saved_and_visitors_counted_once() {
        both(|db| async move {
            let visits = [
                json!({ "path": "/a", "referrer": "www.google.com" }),
                json!({ "path": "/a" }),
                json!({ "path": "/b", "client": "198.51.100.0", "neighbor": "10.0.0.0",
                    "country": "IN" }),
                json!({ "path": "/logo.png", "opens": "image" }),
                json!({ "path": "/pay", "status": 502, "container": "" }),
            ];
            save(&db, many(visits)).await.unwrap();
            // The next day everybody is new.
            let next = 1_798_675_200 + 86_400;
            save(&db, many([json!({ "path": "/a" }), json!({ "path": "/a", "ts": next })]))
                .await
                .unwrap();
            let expected = [
                ("0 browser Firefox", 4),
                ("0 country IN", 1),
                ("0 errors ", 1),
                ("0 page /a", 3),
                ("0 page /b", 1),
                ("0 referrer google.com", 1),
                ("0 requests ", 6),
                ("0 views ", 4),
                ("0 visitors ", 2),
                ("1 browser Firefox", 1),
                ("1 page /a", 1),
                ("1 requests ", 1),
                ("1 views ", 1),
                ("1 visitors ", 1),
            ];
            let expected = expected.map(|(name, count)| (name.to_owned(), count));
            assert_eq!(counts(&db).await, BTreeMap::from(expected));

            let rows = request_logs::Entity::find()
                .order_by_asc(request_logs::Column::Path)
                .all(db.usage())
                .await
                .unwrap();
            assert_eq!(rows.len(), 7);
            let failed = rows.iter().find(|row| row.path == "/pay").unwrap();
            assert_eq!((failed.status, failed.deploy_id.as_deref()), (502, None));
            assert_eq!(rows[0].deploy_id.as_deref(), Some("dep_1"));
        })
        .await;
    }

    #[tokio::test]
    async fn what_the_team_leaves_out_is_a_request_and_no_view() {
        both(|db| async move {
            let (cx, team) = Team::new(db).await;
            let db = &cx.db;
            new_service(&cx, &team, &["svc_1"]).await;
            let skips = Skips {
                paths: vec!["/admin/*".to_owned()],
                addresses: vec!["198.51.100.23".parse().unwrap()],
            };
            let skips = SetVisitorSkips { service_id: "svc_1".to_owned(), skips };
            run(&cx, &team.owner, skips).await.unwrap();
            let visits = [
                json!({ "path": "/admin/x" }),
                json!({ "path": "/admin/y", "status": 500 }),
                json!({ "path": "/a", "client": "198.51.100.0" }),
                json!({ "path": "/a", "client": "192.0.2.0" }),
                // The other app leaves out nothing.
                json!({ "path": "/admin/x", "service": "svc_2" }),
            ];
            save(db, many(visits)).await.unwrap();
            let rows = visitor_counts::Entity::find().all(db.usage()).await.unwrap();
            let count = |service: &str, kind: &str| {
                let fits =
                    |row: &&visitor_counts::Model| row.service_id == service && row.kind == kind;
                rows.iter().filter(fits).map(|row| row.count).sum::<i64>()
            };
            let of = |service| [REQUESTS, ERRORS, VIEWS, VISITORS, PAGE].map(|k| count(service, k));
            assert_eq!(of("svc_1"), [4, 1, 1, 1, 1]);
            assert_eq!(of("svc_2"), [1, 0, 1, 1, 1]);
            assert_eq!(request_logs::Entity::find().count(db.usage()).await.unwrap(), 5);
        })
        .await;
    }

    #[tokio::test]
    async fn a_line_that_is_read_again_changes_nothing() {
        both(|db| async move {
            let lines = [text(json!({})), text(json!({ "client": "198.51.100.0" }))];
            let read = || lines.iter().map(|line| Line::read(line).unwrap()).collect::<Vec<_>>();
            save(&db, read()).await.unwrap();
            let before = counts(&db).await;
            let twice = read().into_iter().chain(read()).collect();
            save(&db, twice).await.unwrap();
            assert_eq!(counts(&db).await, before);
            assert_eq!(before["0 visitors "], 2);
        })
        .await;
    }

    #[tokio::test]
    async fn an_odd_address_does_not_hold_up_the_others() {
        both(|db| async move {
            let odd = ["/\0", "/a\nb", "/\u{202e}", "/'; --", "/%"];
            let odd = odd.map(|path| json!({ "path": path, "referrer": "\0" }));
            save(&db, many(odd)).await.unwrap();
            let counts = counts(&db).await;
            assert_eq!((counts["0 requests "], counts["0 page /\u{FFFD}"]), (5, 1));
        })
        .await;
    }

    #[tokio::test]
    async fn made_up_addresses_do_not_fill_the_disk() {
        both(|db| async move {
            let pages = |from: u64| {
                many((from..from + 700).map(|page| json!({ "path": format!("/{page}") })))
            };
            save(&db, pages(0)).await.unwrap();
            save(&db, pages(600)).await.unwrap();
            let count = counts(&db).await;
            let names = count.keys().filter(|name| name.starts_with("0 page")).count() as u64;
            assert_eq!(names, NAMES_A_DAY + 1);
            assert_eq!((count["0 page /650"], count["0 page *"]), (2, 300));
            assert_eq!((count["0 views "], count["0 visitors "]), (1400, 1));

            shorten(&db, "svc_1", 1000).await.unwrap();
            // All have the same time, so they go together.
            let left = request_logs::Entity::find().count(db.usage()).await.unwrap();
            assert_eq!(left, 0);
        })
        .await;
    }

    #[tokio::test]
    async fn the_oldest_requests_go_first() {
        both(|db| async move {
            let lines =
                (0..10).map(|n| json!({ "ts": 1_798_675_200 + n, "path": format!("/{n}") }));
            save(&db, many(lines)).await.unwrap();
            save(&db, many([json!({ "service": "svc_2" })])).await.unwrap();
            shorten(&db, "svc_1", 3).await.unwrap();
            let rows = request_logs::Entity::find()
                .filter(request_logs::Column::ServiceId.eq("svc_1"))
                .order_by_asc(request_logs::Column::Id)
                .all(db.usage())
                .await
                .unwrap();
            assert_eq!(rows.iter().map(|row| &*row.path).collect::<Vec<_>>(), ["/7", "/8", "/9"]);
            assert_eq!(request_logs::Entity::find().count(db.usage()).await.unwrap(), 4);
        })
        .await;
    }

    #[tokio::test]
    async fn old_things_go_away_and_the_salt_after_a_day() {
        both(|db| async move {
            let pages = (0..150).map(|n| json!({ "path": format!("/{n}") }));
            save(&db, many(pages.chain([json!({ "path": "/7" })]))).await.unwrap();
            let left = async || {
                (
                    request_logs::Entity::find().count(db.usage()).await.unwrap(),
                    visitors_seen::Entity::find().count(db.usage()).await.unwrap(),
                    visitor_salts::Entity::find().count(db.usage()).await.unwrap(),
                    counts(&db).await.len(),
                )
            };
            // 150 pages, a browser, requests, views and visitors.
            tidy(&db, (DAY + 1) * DAY_MS).await.unwrap();
            assert_eq!(left().await, (151, 1, 1, 154));
            tidy(&db, (DAY + 2) * DAY_MS).await.unwrap();
            assert_eq!(left().await, (151, 0, 0, 104));
            assert_eq!(counts(&db).await["0 page /7"], 2);
            tidy(&db, (DAY + 8) * DAY_MS).await.unwrap();
            assert_eq!(left().await, (0, 0, 0, 104));
            tidy(&db, (DAY + 90) * DAY_MS).await.unwrap();
            assert_eq!(left().await, (0, 0, 0, 0));
        })
        .await;
    }

    async fn new_service(cx: &Cx, team: &Team, ids: &[&str]) {
        let project = CreateProject::new(&team.id, "Shop");
        let Outcome::Done { .. } = run(cx, &team.owner, project).await.unwrap() else {
            panic!("it waits for approval");
        };
        let environment = environments::Entity::find().one(cx.db.read()).await.unwrap().unwrap();
        for id in ids {
            let tx = cx.db.begin_write().await.unwrap();
            services::Entity::insert(services::ActiveModel {
                id: Set((*id).to_owned()),
                environment_id: Set(environment.id.clone()),
                server_id: Set(LOCAL_SERVER.to_owned()),
                kind: Set(ServiceKind::App),
                name: Set((*id).to_owned()),
                slug: Set(id.replace('_', "-")),
                ..Default::default()
            })
            .exec_without_returning(&*tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
    }

    #[tokio::test]
    async fn an_app_that_is_deleted_for_good_leaves_nothing() {
        both(|db| async move {
            let (cx, team) = Team::new(db).await;
            let db = &cx.db;
            new_service(&cx, &team, &["svc_1", "svc_2"]).await;
            for id in ["svc_1", "svc_2"] {
                let skips = Skips { paths: vec!["/a".to_owned()], addresses: Vec::new() };
                let skips = SetVisitorSkips { service_id: id.to_owned(), skips };
                run(&cx, &team.owner, skips).await.unwrap();
                let on = SetRequestLogs { service_id: id.to_owned(), on: true };
                run(&cx, &team.owner, on).await.unwrap();
            }
            save(db, many(["svc_1", "svc_2"].map(|id| json!({ "service": id })))).await.unwrap();
            forget_deleted(db).await.unwrap();
            assert_eq!(all_on(db.read()).await.unwrap().len(), 2);

            let tx = db.begin_write().await.unwrap();
            services::Entity::delete_by_id("svc_1").exec(&*tx).await.unwrap();
            tx.commit().await.unwrap();
            forget_deleted(db).await.unwrap();
            assert_eq!(all_on(db.read()).await.unwrap(), HashSet::from(["svc_2".to_owned()]));
            let left = all_with_skips(db.read()).await.unwrap();
            assert_eq!(left, BTreeSet::from(["svc_2".to_owned()]));
            let usage = db.usage();
            let requests = request_logs::Entity::find().all(usage).await.unwrap();
            let seen = visitors_seen::Entity::find().all(usage).await.unwrap();
            let counts = visitor_counts::Entity::find().all(usage).await.unwrap();
            assert_eq!((requests.len(), seen.len()), (1, 1));
            assert!(requests[0].service_id == "svc_2" && seen[0].service_id == "svc_2");
            assert!(!counts.is_empty() && counts.iter().all(|row| row.service_id == "svc_2"));
        })
        .await;
    }
}
