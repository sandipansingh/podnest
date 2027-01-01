//! What a version shows about itself when it runs, and its file does not say: whether its only open
//! port is a website, and which services run only once.

use std::{collections::BTreeSet, time::Duration};

use podnest_actions::areas::{
    compose::{Project, Restart, Service, StackSettings},
    services::Found,
};
use podnest_core::{Error, Result};
use tokio::time::Instant;

use super::{run::CRASHES_ALLOWED, version::Version};
use crate::{
    Engine,
    deploy::{check::Seen, find},
    host::ContainerState,
};

/// How long a port must refuse to speak HTTP. A website may do so while it starts.
const NO_WEBSITE_AFTER: Duration = Duration::from_secs(10);
/// An answer that takes longer may still come: some websites are slow the first time.
const AT_ONCE: Duration = Duration::from_secs(6);
/// How often a new service must end well before it counts as one that runs once. The first times,
/// Docker waits less than a second before it starts it again.
const ENDS_WELL: u32 = 3;

pub(super) const NOT_A_WEBSITE: &str = "The only open port does not speak HTTP, so this version \
     has no page for visitors. Add a page in the settings if it should have one.";

pub(super) fn ran_once(name: &str) -> String {
    format!(
        "{name} ended without an error, so it is a task that runs once with each version. If it \
         should always run, add restart: always to it in the Compose file."
    )
}

/// Takes over what the live version has shown, and guesses the page if nobody named one.
pub(super) async fn from_live(
    engine: &Engine,
    found: &Found,
    project: &Project,
    settings: &mut StackSettings,
) {
    let live = live(engine, found).await;
    settings.run_once = live.as_ref().map_or_else(BTreeSet::new, |live| {
        // With another image or command, it may be a server now.
        let is_same = |name: &&String| {
            let what = |project: &Project| {
                let Service { image, entrypoint, command, .. } = project.services.get(*name)?;
                Some((image.clone(), entrypoint.clone(), command.clone()))
            };
            project.may_run_once(name) && what(project) == what(&live.project)
        };
        live.settings.run_once.iter().filter(is_same).cloned().collect()
    });
    let is_first = found.service.live_deploy_id.is_none();
    settings.own_volumes = gets_own_volumes(is_first, live.as_ref());
    settings.not_a_website = None;
    settings.guessed_page = false;
    if settings.web.is_empty()
        && let Some(web) = project.guess_web()
    {
        let live = live.map(|live| live.settings);
        if live.as_ref().is_some_and(|live| live.not_a_website.as_ref() == Some(&web)) {
            settings.not_a_website = Some(web);
            return;
        }
        // What was a website has to answer as one.
        settings.guessed_page = !live.is_some_and(|live| live.web.contains(&web));
        settings.web.push(web);
    }
}

/// Whether a volume without a name gets its own place, although another volume has the usual one. A
/// live version that cannot be read may have its data there, so then nothing moves.
fn gets_own_volumes(is_first: bool, live: Option<&Version>) -> bool {
    let is_apart = |live: &Version| live.settings.own_volumes || !live.project.shares_volumes();
    live.map_or(is_first, is_apart)
}

async fn live(engine: &Engine, found: &Found) -> Option<Version> {
    let id = found.service.live_deploy_id.as_ref()?;
    let open = async { Version::open(engine, found, &find(engine, id).await?) };
    let open: Result<Version> = open.await;
    open.inspect_err(|error| tracing::warn!("the live version {id} cannot be read: {error}")).ok()
}

/// The services that the live version runs all the time. They may end well now and then, for
/// example while their database starts.
pub(super) async fn known(engine: &Engine, found: &Found) -> BTreeSet<String> {
    let Some(live) = live(engine, found).await else { return BTreeSet::new() };
    let names = live.project.services.into_keys();
    names.filter(|name| !live.settings.run_once.contains(name)).collect()
}

/// Whether a service that ended shows that it should run only once.
pub(super) fn runs_once(
    version: &Version,
    name: &str,
    is_known: bool,
    state: &ContainerState,
) -> bool {
    let times = if is_known { CRASHES_ALLOWED } else { ENDS_WELL } - 1;
    state.restarting
        && state.exit_code == Some(0)
        && state.restarts >= times
        && !version.settings.web.iter().any(|web| web.service == name)
        && version.project.may_run_once(name)
}

/// Says what to write into the file, if a service may only have ended because it was done.
pub(crate) fn hint(service: &Service, exit_code: Option<i64>, error: Error) -> Error {
    match error {
        Error::Conflict { .. }
            if exit_code == Some(0)
                && service.restart == Restart::Always
                && !service.names_restart =>
        {
            Error::conflict(format!(
                "{}\nIf it should run only once, add restart: \"no\" to it in the Compose file.",
                error.public_message()
            ))
        }
        error => error,
    }
}

/// Whether the page that nobody named is a website after all.
pub(crate) struct Guess {
    may_be_wrong: bool,
    silent_since: Option<Instant>,
}

impl Guess {
    pub fn of(version: &Version) -> Self {
        Self { may_be_wrong: version.settings.guessed_page, silent_since: None }
    }

    /// The last values for the script: for how many seconds to ask, and how. Short, so that a crash
    /// in between is noticed, and only once if it matters how fast the answer is.
    pub fn how(&self, left: u64) -> (String, &'static str) {
        if self.may_be_wrong { ("0".into(), "guess") } else { (left.min(5).to_string(), "") }
    }

    /// Call it after each answer that was not good.
    pub fn is_wrong(&mut self, seen: &Seen, port: u16, took: Duration, left: u64) -> bool {
        if !self.may_be_wrong || seen.status.is_some() || !seen.open.contains(&port) {
            self.silent_since = None;
            return false;
        }
        if left == 0 || seen.is_other {
            return true;
        }
        if took > AT_ONCE {
            self.silent_since = None;
            return false;
        }
        self.silent_since.get_or_insert_with(Instant::now).elapsed() >= NO_WEBSITE_AFTER
    }
}

#[cfg(test)]
mod tests {
    use podnest_actions::areas::compose::Content;

    use super::*;

    #[test]
    fn volumes_only_move_apart_when_no_data_can_be_lost() {
        let live = |own_volumes, volumes: &str| {
            let compose = format!(
                "services: {{ web: {{ image: a, volumes: {volumes} }} }}\n\
                 volumes: {{ web-data: }}"
            );
            let content = Content { compose: compose.into(), ..Default::default() };
            let settings = StackSettings { own_volumes, ..Default::default() };
            Version::read("dep_1", settings, &content, Default::default()).unwrap()
        };
        let (shared, apart) = ("['web-data:/lib', /data]", "['web-data:/lib']");
        assert!(gets_own_volumes(true, None), "the first version");
        assert!(!gets_own_volumes(false, None), "a live one that cannot be read");
        assert!(!gets_own_volumes(false, Some(&live(false, shared))));
        assert!(gets_own_volumes(false, Some(&live(true, shared))));
        assert!(gets_own_volumes(false, Some(&live(false, apart))));
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_guessed_port_that_never_speaks_http_is_no_website() {
        let open = || Seen { open: vec![7000], ..Seen::default() };
        let fast = Duration::from_secs(1);
        let ask = async |guess: &mut Guess, seen: &Seen, took, left| {
            let first = guess.is_wrong(seen, 7000, took, left);
            tokio::time::sleep(NO_WEBSITE_AFTER).await;
            (first, guess.is_wrong(seen, 7000, took, left))
        };
        let guess = |may_be_wrong| Guess { may_be_wrong, silent_since: None };
        assert_eq!(ask(&mut guess(true), &open(), fast, 60).await, (false, true));
        assert_eq!(ask(&mut guess(false), &open(), fast, 0).await, (false, false), "a named page");
        let broken = Seen { status: Some(500), ..open() };
        assert_eq!(ask(&mut guess(true), &broken, fast, 0).await, (false, false));
        assert_eq!(ask(&mut guess(true), &Seen::default(), fast, 0).await, (false, false));
        // One that says nothing may be a slow website, until the time is over.
        let slow = Duration::from_secs(10);
        assert_eq!(ask(&mut guess(true), &open(), slow, 60).await, (false, false));
        assert!(guess(true).is_wrong(&open(), 7000, slow, 0));
        let other = Seen { is_other: true, ..open() };
        assert!(guess(true).is_wrong(&other, 7000, slow, 60));
    }
}
