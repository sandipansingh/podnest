use std::{fs, io::Write};

use flate2::{Compression, write::GzEncoder};
use podnest_actions::areas::old_logs::{open_name, packed_name};
use podnest_core::Secret;
use tempfile::TempDir;

use super::*;

/// Two packed files and one that is still open, with ten lines each: `line 0` to `line 29`.
fn logs() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    for number in 0..3 {
        let mut text = Vec::new();
        let first = number as i64 * 10;
        for at_ms in first..first + 10 {
            let line = SavedLine {
                at_ms,
                source: if at_ms % 2 == 0 { "web" } else { "worker" }.into(),
                stream: if at_ms % 10 == 3 { Stream::Err } else { Stream::Out },
                deploy_id: Some(format!("dep_{number}")),
                text: format!("Line {at_ms} hunter2-hunter2"),
            };
            serde_json::to_writer(&mut text, &line).unwrap();
            text.push(b'\n');
        }
        if number == 2 {
            // Being written right now.
            text.extend_from_slice(b"{\"a\":30,\"f\":\"we");
            fs::write(folder.path().join(open_name(number)), text).unwrap();
        } else {
            let name = packed_name(number, (first, first + 9));
            let file = File::create(folder.path().join(name)).unwrap();
            let mut packed = GzEncoder::new(file, Compression::default());
            packed.write_all(&text).unwrap();
            packed.finish().unwrap();
        }
    }
    folder
}

fn hidden() -> Hidden {
    Hidden::new([Secret::from("hunter2-hunter2")])
}

/// Reads all pages, and returns the times on each.
fn pages(folder: &TempDir, filter: &Filter, limit: usize, budget: Budget) -> Vec<Vec<i64>> {
    let (mut pages, mut before) = (Vec::new(), Place::NEWEST);
    loop {
        let page = search(folder.path(), filter, &hidden(), before, limit, budget).unwrap();
        assert!(page.lines.iter().all(|line| line.text.ends_with(" ***")), "{:?}", page.lines);
        pages.push(page.lines.iter().map(|line| line.at_ms).collect());
        assert!(pages.len() < 50, "it does not end");
        match page.next {
            Some(next) => before = Place::read(&next.to_string()).unwrap(),
            None => return pages,
        }
    }
}

fn newest_first(from: i64, to: i64) -> Vec<i64> {
    (from..to).rev().collect()
}

#[test]
fn pages_go_back_through_all_files_and_miss_nothing() {
    let folder = logs();
    for limit in [1, 7, 10, 29, 30, 200] {
        let all = pages(&folder, &Filter::default(), limit, Budget::NORMAL);
        assert!(all.iter().all(|page| page.len() <= limit));
        assert_eq!(all.concat(), newest_first(0, 30), "{limit}");
    }
    // A page is also full when its texts are long.
    let small = Budget { page: 50, ..Budget::NORMAL };
    let all = pages(&folder, &Filter::default(), 200, small);
    assert!(all.len() > 5, "{all:?}");
    assert_eq!(all.concat(), newest_first(0, 30));
}

#[test]
fn a_search_that_finds_little_stops_and_goes_on_when_asked() {
    let folder = logs();
    let filter = Filter { text: "line 3 ".into(), ..Filter::default() };
    let one_file = Budget { bytes: 1, ..Budget::NORMAL };
    assert_eq!(pages(&folder, &filter, 200, one_file), [vec![], vec![], vec![3]]);
    let first =
        search(folder.path(), &filter, &hidden(), Place::NEWEST, 200, one_file).unwrap();
    assert_eq!(first.searched_to, Some(20));
}

#[test]
fn filters_work_together() {
    let folder = logs();
    let found = |filter: Filter| pages(&folder, &filter, 200, Budget::NORMAL).concat();
    assert_eq!(found(Filter { from: 8, to: Some(11), ..Filter::default() }), [11, 10, 9, 8]);
    let errors = Filter { stream: Some(Stream::Err), ..Filter::default() };
    assert_eq!(found(errors), [23, 13, 3]);
    let web = Filter {
        source: Some("web".into()),
        deploy_id: Some("dep_1".into()),
        ..Filter::default()
    };
    assert_eq!(found(web), [18, 16, 14, 12, 10]);
    assert_eq!(found(Filter { text: "line 29".into(), ..Filter::default() }), [29]);
}

#[test]
fn searching_for_a_secret_finds_nothing() {
    let folder = logs();
    for text in ["hunter2-hunter2", "hunter2-h", "29 hunter"] {
        let filter = Filter { text: text.into(), ..Filter::default() };
        assert!(pages(&folder, &filter, 200, Budget::NORMAL).concat().is_empty(), "{text}");
    }
}

#[test]
fn a_damaged_file_does_not_hide_the_others() {
    let folder = logs();
    let packed = folder.path().join(packed_name(1, (10, 19)));
    let half = fs::read(&packed).unwrap();
    fs::write(&packed, &half[..half.len() / 2]).unwrap();
    let all = pages(&folder, &Filter::default(), 200, Budget::NORMAL).concat();
    assert_eq!(all.iter().filter(|at| **at < 10 || **at >= 20).count(), 20);
    assert!(Place::read("1").is_none() && Place::read("1.x").is_none());
}
