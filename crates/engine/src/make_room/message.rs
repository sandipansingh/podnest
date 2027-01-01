//! What the teams hear after a cleaning.

use std::collections::BTreeMap;

use podnest_actions::areas::{
    make_room::{EVENT, LastCleaning},
    notifications::send,
};
use podnest_core::Result;
use podnest_db::{
    WriteTx,
    entities::{servers, teams},
    sea_orm::{EntityTrait, QueryOrder},
};
use podnest_integrations::notifications::{Level, Notice};

use super::Gone;
use crate::Engine;

const MB: u64 = 1024 * 1024;
/// Less is not worth a message.
const LEAST_BYTES: u64 = 100 * MB;
/// The activity list has them all.
const MOST_APPS: usize = 20;

/// The server's team hears how much room there is, and every team which of its versions are gone.
/// No team reads the names of another one's apps.
pub(super) async fn tell(
    engine: &Engine,
    tx: &WriteTx,
    server_id: &str,
    last: &LastCleaning,
    gone: &[Gone],
) -> Result<()> {
    if gone.is_empty() && last.freed_bytes < LEAST_BYTES {
        return Ok(());
    }
    let Some(server) = servers::Entity::find_by_id(server_id).one(&**tx).await? else {
        return Ok(());
    };
    let owner = match &server.team_id {
        Some(team) => Some(team.clone()),
        // A server for everybody is looked after by the first team.
        None => {
            let first = teams::Entity::find().order_by_asc(teams::Column::Id);
            first.one(&**tx).await?.map(|team| team.id)
        }
    };
    let mut teams: BTreeMap<&str, Vec<&Gone>> = BTreeMap::new();
    for one in gone {
        teams.entry(&one.team_id).or_default().push(one);
    }
    if let Some(owner) = &owner {
        teams.entry(owner).or_default();
    }
    for (team, gone) in teams {
        let mut text = Vec::new();
        if owner.as_deref() == Some(team) {
            text.push(room(last));
        }
        if !gone.is_empty() {
            text.push(versions(&gone));
        }
        let notice = Notice {
            event: EVENT.to_owned(),
            level: Level::Info,
            title: format!("Podnest made room on the disk of {}", server.name),
            text: text.join(" "),
            facts: Vec::new(),
            url: None,
            at_ms: engine.cx.clock.now_ms(),
        };
        send(tx, &*engine.cx.clock, team, &notice).await?;
    }
    Ok(())
}

fn room(last: &LastCleaning) -> String {
    let mb = last.freed_bytes / MB;
    let freed =
        if mb < 1024 { format!("{mb} MB") } else { format!("{:.1} GB", mb as f64 / 1024.0) };
    let now = last.used_percent.map(|used| format!(" The disk is {used}% full now."));
    let what = match last.versions {
        0 => "It deleted what builds left behind.".to_owned(),
        1 => "It deleted what builds left behind and 1 old version of an app.".to_owned(),
        count => format!("It deleted what builds left behind and {count} old versions of apps."),
    };
    format!("{freed} more is free.{} {what}", now.unwrap_or_default())
}

fn versions(gone: &[&Gone]) -> String {
    let mut apps: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for one in gone {
        apps.entry(&one.app).or_default().push(one.number);
    }
    let more = apps.len().saturating_sub(MOST_APPS);
    let list = apps.into_iter().take(MOST_APPS).map(|(app, mut numbers)| {
        numbers.sort_unstable();
        let numbers: Vec<_> = numbers.iter().map(|number| format!("#{number}")).collect();
        format!("{app} {}", numbers.join(", "))
    });
    let mut list = list.collect::<Vec<_>>().join("; ");
    if more > 0 {
        list += &format!("; and {more} more apps");
    }
    format!(
        "You cannot go back to these versions any more: {list}. Deploy a commit again to get its \
         version back."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_names_every_version_that_is_gone() {
        let gone = |app: &str, number| Gone { team_id: "team_1".into(), app: app.into(), number };
        let all = [gone("Web in Shop", 4), gone("Web in Shop", 3), gone("Api in Shop", 7)];
        let text = versions(&all.iter().collect::<Vec<_>>());
        assert!(text.contains(": Api in Shop #7; Web in Shop #3, #4."), "{text}");
        let many: Vec<_> = (0..25).map(|n| gone(&format!("App {n:02}"), 1)).collect();
        let text = versions(&many.iter().collect::<Vec<_>>());
        assert!(text.contains("App 19 #1; and 5 more apps.") && !text.contains("App 20"), "{text}");
    }

    #[test]
    fn it_says_how_much_room_there_is() {
        let last = LastCleaning {
            freed_bytes: 1536 * MB,
            versions: 2,
            used_percent: Some(71),
            ..Default::default()
        };
        assert_eq!(
            room(&last),
            "1.5 GB more is free. The disk is 71% full now. It deleted what builds left behind and \
             2 old versions of apps."
        );
    }
}
