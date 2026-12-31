use std::os::unix::fs::symlink;

use flate2::read::MultiGzDecoder;
use podnest_core::Stream;
use tempfile::TempDir;

use super::*;

const SMALL: Limits = Limits { file: 1000, service: 1_000_000, together: 1_000_000, free: 0 };
const HOUR_MS: i64 = 60 * 60 * 1000;

fn new(limits: Limits) -> (TempDir, Store) {
    let data = tempfile::tempdir().unwrap();
    let store = Store::new(data.path().to_owned(), limits);
    (data, store)
}

fn line(at_ms: i64, text: &str) -> SavedLine {
    let (source, text) = ("shop".to_owned(), text.to_owned());
    SavedLine { at_ms, source, stream: Stream::Out, deploy_id: None, text }
}

fn at(at_ms: i64) -> Position {
    Position { at_ms, lines: 1 }
}

/// One batch with one line of about 100 bytes.
async fn add(store: &Store, service: &str, at_ms: i64) {
    // Different texts, or packing would make them tiny.
    let text = format!("{at_ms} {}", podnest_core::new_id("text"));
    store.add(service, "c1", vec![line(at_ms, &text)], at(at_ms), 0).await.unwrap();
}

fn files(data: &TempDir, service: &str) -> Vec<podnest_actions::areas::old_logs::Segment> {
    segments(&folder(data.path()).join(service)).unwrap()
}

fn texts(data: &TempDir, service: &str) -> Vec<String> {
    let mut all = String::new();
    for file in files(data, service) {
        let read = File::open(&file.path).unwrap();
        match file.is_packed() {
            true => MultiGzDecoder::new(read).read_to_string(&mut all).unwrap(),
            false => { read }.read_to_string(&mut all).unwrap(),
        };
    }
    all.lines().map(|line| serde_json::from_str::<SavedLine>(line).unwrap().text).collect()
}

#[tokio::test]
async fn full_files_are_packed_and_no_line_is_lost() {
    let (data, store) = new(SMALL);
    assert_eq!(store.position("svc_1", "c1").await.unwrap(), Position::default());
    for number in 1..=30 {
        let lines = vec![line(number, &format!("line {number} {}", "x".repeat(60)))];
        store.add("svc_1", "c1", lines, at(number), 0).await.unwrap();
    }
    let found = files(&data, "svc_1");
    assert!(found.len() > 2 && found[0].is_packed(), "{found:?}");
    assert_eq!(found[0].times.unwrap().0, 1);
    let texts = texts(&data, "svc_1");
    assert_eq!(texts.len(), 30);
    assert!(texts[29].starts_with("line 30 "));
    assert_eq!(store.position("svc_1", "c1").await.unwrap(), at(30));
    assert_eq!(store.position("svc_1", "c2").await.unwrap(), Position::default());
}

#[tokio::test]
async fn what_a_crash_left_behind_is_not_there_twice() {
    let (data, store) = new(SMALL);
    let batch = |text: &str| vec![line(1, text)];
    store.add("svc_1", "c1", batch("a"), at(1), 0).await.unwrap();
    // A batch was written, but the state was not. So its lines come again.
    let open = files(&data, "svc_1").remove(0).path;
    let mut half = OpenOptions::new().append(true).open(&open).unwrap();
    half.write_all(b"{\"a\":2,\"f\":\"shop\"").unwrap();
    store.add("svc_1", "c1", batch("b"), at(2), 0).await.unwrap();
    assert_eq!(texts(&data, "svc_1"), ["a", "b"]);

    // The file was packed, but the state does not say so.
    let packed = open.with_file_name(packed_name(1, (1, 1)));
    let mut gz = GzEncoder::new(File::create(packed).unwrap(), Compression::default());
    gz.write_all(&fs::read(&open).unwrap()).unwrap();
    gz.finish().unwrap();
    store.add("svc_1", "c1", batch("c"), at(3), 0).await.unwrap();
    assert_eq!(texts(&data, "svc_1"), ["a", "b", "c"]);
}

#[tokio::test]
async fn after_a_lost_state_it_goes_on_without_the_old_lines() {
    let (data, store) = new(SMALL);
    add(&store, "svc_1", 1).await;
    fs::write(folder(data.path()).join("svc_1").join(STATE), "{\"num").unwrap();
    let position = store.position("svc_1", "c1").await.unwrap();
    assert!(position.at_ms > 1_700_000_000_000, "{position:?}");
    add(&store, "svc_1", 2).await;
    assert_eq!(texts(&data, "svc_1").len(), 2);
}

#[tokio::test]
async fn a_service_never_takes_more_than_its_room() {
    let (data, store) = new(Limits { service: 3000, ..SMALL });
    for number in 1..=200 {
        add(&store, "svc_1", number).await;
    }
    let size: u64 = files(&data, "svc_1").iter().map(|file| file.bytes).sum();
    assert!(size <= 3000 + SMALL.file, "{size}");
    let texts = texts(&data, "svc_1");
    assert!(texts.len() > 10 && texts.last().unwrap().starts_with("200 "), "{texts:?}");
}

#[tokio::test]
async fn whoever_has_the_most_makes_room_for_all() {
    let (data, store) = new(Limits { together: 5000, ..SMALL });
    add(&store, "svc_quiet", 1).await;
    for number in 1..=200 {
        add(&store, "svc_loud", number).await;
    }
    store.shorten_all(&HashMap::new()).await.unwrap();
    let size = |id: &str| files(&data, id).iter().map(|file| file.bytes).sum::<u64>();
    assert!(size("svc_quiet") + size("svc_loud") <= 5000);
    assert_eq!(texts(&data, "svc_quiet").len(), 1);
    assert!(texts(&data, "svc_loud").last().unwrap().starts_with("200 "));

    // Not even files that are still written to may go past it.
    let store = Store::new(data.path().to_owned(), Limits { together: 0, ..SMALL });
    store.shorten_all(&HashMap::new()).await.unwrap();
    assert!(texts(&data, "svc_quiet").is_empty() && texts(&data, "svc_loud").is_empty());
    add(&store, "svc_quiet", 2).await;
    assert_eq!(texts(&data, "svc_quiet").len(), 1);
}

#[tokio::test]
async fn a_team_with_many_services_does_not_push_out_the_logs_of_others() {
    let (data, store) = new(Limits { together: 6000, ..SMALL });
    let mut teams = HashMap::from([("svc_other".to_owned(), "other".to_owned())]);
    for number in 1..=30 {
        add(&store, "svc_other", number).await;
    }
    let before = texts(&data, "svc_other");
    // Each has less than the only one of the other team.
    for app in 0..20 {
        let id = format!("svc_{app}");
        for number in 1..=20 {
            add(&store, &id, number).await;
        }
        teams.insert(id, "many".to_owned());
    }
    store.shorten_all(&teams).await.unwrap();
    assert_eq!(texts(&data, "svc_other"), before);
    let all = store.services().unwrap();
    let size: u64 = all.iter().flat_map(|id| files(&data, id)).map(|file| file.bytes).sum();
    assert!(size <= 6000, "{size}");
}

#[tokio::test]
async fn nothing_is_saved_on_a_disk_that_is_almost_full() {
    let (data, store) = new(Limits { free: u64::MAX, ..SMALL });
    let refused = store.add("svc_1", "c1", vec![line(1, "a")], at(1), 0).await.unwrap_err();
    assert!(refused.public_message().contains("almost full"), "{refused:?}");
    assert!(files(&data, "svc_1").is_empty());
    // So it is read again later.
    assert_eq!(store.position("svc_1", "c1").await.unwrap(), Position::default());
}

#[tokio::test]
async fn old_lines_go_and_a_cleared_log_is_not_read_again() {
    let (data, store) = new(SMALL);
    let now = 100 * DAY_MS;
    let keep = Keep { on: true, days: 2, ..Keep::default() };
    // Four days ago, on a quiet day, and today.
    add(&store, "svc_1", now - 4 * DAY_MS).await;
    store.tidy("svc_1", Some(keep), now - 3 * DAY_MS + HOUR_MS).await.unwrap();
    assert!(files(&data, "svc_1")[0].is_packed());
    add(&store, "svc_1", now - HOUR_MS).await;
    assert_eq!(texts(&data, "svc_1").len(), 2);
    store.tidy("svc_1", Some(keep), now).await.unwrap();
    assert_eq!(texts(&data, "svc_1").len(), 1);

    // The clock of the app's server is an hour ahead. Its lines go too.
    add(&store, "svc_1", now + HOUR_MS).await;
    let cleared = Keep { clears: 1, ..keep };
    store.tidy("svc_1", Some(cleared), now).await.unwrap();
    assert!(texts(&data, "svc_1").is_empty());
    assert_eq!(store.position("svc_1", "c1").await.unwrap(), at(now + HOUR_MS));

    // These were read before, and only now arrive.
    let late = store.add("svc_1", "c1", vec![line(now, "late")], at(now), 0).await;
    assert!(late.is_err() && texts(&data, "svc_1").is_empty());
    store.add("svc_1", "c1", vec![line(now, "new")], at(now), 1).await.unwrap();
    store.tidy("svc_1", Some(cleared), now + 2).await.unwrap();
    assert_eq!(texts(&data, "svc_1"), ["new"]);
    // New lines never stand beside old ones, even if they come before the job that deletes.
    store.add("svc_1", "c1", vec![line(now, "newer")], at(now), 2).await.unwrap();
    assert_eq!(texts(&data, "svc_1"), ["newer"]);
    // The service is gone for good.
    store.tidy("svc_1", None, now).await.unwrap();
    assert!(store.services().unwrap().is_empty());
}

#[tokio::test]
async fn a_link_never_leads_to_another_file() {
    let (data, store) = new(SMALL);
    let (outside, other) = (tempfile::tempdir().unwrap(), data.path().join("other"));
    fs::write(&other, "keep").unwrap();
    add(&store, "svc_1", 1).await;
    let own = folder(data.path()).join("svc_1");
    for name in [open_name(1), STATE.to_owned(), NEW_STATE.to_owned()] {
        fs::remove_file(own.join(&name)).ok();
        symlink(&other, own.join(&name)).unwrap();
        assert!(store.add("svc_1", "c1", vec![line(2, "x")], at(2), 0).await.is_err(), "{name}");
        fs::remove_file(own.join(&name)).unwrap();
    }
    symlink(outside.path(), folder(data.path()).join("svc_2")).unwrap();
    assert!(store.add("svc_2", "c1", vec![line(2, "x")], at(2), 0).await.is_err());
    store.tidy("svc_2", None, 0).await.unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert_eq!(store.services().unwrap(), ["svc_1"]);
}
