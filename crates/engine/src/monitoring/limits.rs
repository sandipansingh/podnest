//! Servers and apps that run out of memory or processor time. It compares what `usage` measured in
//! the last minutes, so it knows nothing while monitoring is off.

use std::collections::HashSet;

use podnest_actions::areas::{
    app_sleep::asleep_apps,
    autoscale, databases,
    deploys::stopped_apps,
    services::{AppSettings, Found},
};
use podnest_core::{Error, Result};
use podnest_db::{
    entities::{alerts, deploys, servers, services, usage_samples},
    kinds::ServiceKind,
    sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect},
};
use podnest_integrations::notifications::Level;

use super::{
    Meter, Watch,
    trouble::{Known, Subject, notice, team_of},
    usage::Used,
};

const HIGH_PERCENT: i64 = 90;
/// Lower than `HIGH_PERCENT`, so that numbers around it do not send message after message.
const FINE_PERCENT: i64 = 80;
const MINUTE_MS: i64 = 60 * 1000;
/// Without a number for longer than this, nobody knows what was in between.
const GAP_MS: i64 = 3 * MINUTE_MS;
/// What goes up and down all the time is reported again after this, at the earliest.
const QUIET_MS: i64 = 60 * MINUTE_MS;
/// The longest time that a rule looks back.
pub(super) const LONGEST_MS: i64 = What::Cpu.minutes() * MINUTE_MS;
const MB: i64 = 1024 * 1024;
/// Their settings can be large, so not all of them are in memory together.
const SERVICES_AT_ONCE: u64 = 50;

#[derive(Clone, Copy)]
enum What {
    Memory,
    Cpu,
}

impl What {
    /// How long it has to last. A build may keep a server busy for quite some time.
    const fn minutes(self) -> i64 {
        match self {
            Self::Memory => 10,
            Self::Cpu => 30,
        }
    }

    fn used(self, sample: &Used) -> i64 {
        match self {
            Self::Memory => sample.memory_bytes,
            Self::Cpu => sample.cpu_milli,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Cpu => "processor time",
        }
    }

    fn amount(self, used: i64, most: i64) -> String {
        let (used, most) = (used as f64, most as f64);
        match self {
            Self::Memory if most < 1024.0 * MB as f64 => {
                format!("{:.0} of {:.0} MB", used / MB as f64, most / MB as f64)
            }
            Self::Memory => {
                let gb = 1024.0 * MB as f64;
                format!("{:.1} of {:.1} GB", used / gb, most / gb)
            }
            Self::Cpu => format!("{:.1} of {:.1} cores", used / 1000.0, most / 1000.0),
        }
    }
}

#[derive(Clone, Copy)]
enum One<'a> {
    Server(&'a servers::Model),
    Service(&'a services::Model),
}

impl One<'_> {
    fn name(&self) -> &str {
        match self {
            Self::Server(server) => &server.name,
            Self::Service(service) => &service.name,
        }
    }

    fn subject(&self) -> Subject {
        match self {
            Self::Server(server) => Subject::Server(server.id.clone()),
            Self::Service(service) => Subject::Service(service.id.clone()),
        }
    }

    /// `None` if nobody is to hear about it.
    async fn team_id(&self, watch: &Watch<'_>) -> Result<Option<String>> {
        match self {
            Self::Server(server) => team_of(watch, server).await,
            Self::Service(service) => {
                Ok(active(watch, &service.id).await?.map(|found| found.place.project.team_id))
            }
        }
    }
}

/// `None` if the service, its environment or its project is in the bin.
async fn active(watch: &Watch<'_>, service_id: &str) -> Result<Option<Found>> {
    match Found::find_active(watch.db.read(), service_id).await {
        Ok(found) => Ok(Some(found)),
        Err(Error::NotFound { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// One thing to look at: the memory or the processor time of all servers, or of all apps.
struct Rule {
    what: What,
    /// The event of the message, and the name of the alert.
    high: &'static str,
    fine: &'static str,
    /// What happens when nothing is left.
    then: &'static str,
    known: Known,
}

impl Rule {
    async fn load(
        watch: &Watch<'_>,
        what: What,
        [high, fine]: [&'static str; 2],
        then: &'static str,
    ) -> Result<Self> {
        Ok(Self { what, high, fine, then, known: Known::load(watch, high).await? })
    }

    /// Tells the team if it is new, or over.
    async fn look(
        &self,
        watch: &Watch<'_>,
        one: One<'_>,
        samples: &[Used],
        most: i64,
    ) -> Result<()> {
        let now = watch.clock.now_ms();
        let minutes = self.what.minutes();
        let from = now - minutes * MINUTE_MS;
        let samples = &samples[samples.partition_point(|sample| sample.at < from)..];
        let Some(last) = samples.last() else { return Ok(()) };
        let times = [from].into_iter().chain(samples.iter().map(|one| one.at)).chain([now]);
        if most <= 0 || times.clone().zip(times.skip(1)).any(|(a, b)| b - a > GAP_MS) {
            return Ok(());
        }
        let sum: i64 = samples.iter().map(|sample| self.what.used(sample)).sum();
        let used = sum / samples.len() as i64;
        let percent = |used: i64| used.saturating_mul(100) / most;
        let (name, what, subject) = (one.name(), self.what.name(), one.subject());
        // Each number is about the minute before it. A new version has fewer.
        let measured = (now - samples[0].at + MINUTE_MS * 3 / 2) / MINUTE_MS;
        let measured = measured.min(minutes);
        let numbers = format!(
            "{} on average in the last {measured} minutes.",
            self.what.amount(used.min(most), most)
        );
        if percent(used) < FINE_PERCENT {
            let title = format!("{name} has enough {what} again");
            let notice = notice(watch, self.fine, Level::Success, title, numbers);
            return self.known.close(watch, &subject, notice).await;
        }
        // It may just have ended.
        if percent(used) < HIGH_PERCENT || percent(self.what.used(last)) < FINE_PERCENT {
            return Ok(());
        }
        if self.known.has(&subject) || self.was_just_over(watch, &subject).await? {
            return Ok(());
        }
        let Some(team_id) = one.team_id(watch).await? else { return Ok(()) };
        let title = format!("{name} uses {}% of its {what}", percent(used).min(100));
        let text = format!("{numbers} {}", self.then);
        let notice = notice(watch, self.high, Level::Warning, title, text);
        self.known.open(watch, &team_id, subject, notice).await
    }

    async fn was_just_over(&self, watch: &Watch<'_>, subject: &Subject) -> Result<bool> {
        let closed = alerts::Entity::find()
            .filter(alerts::Column::Rule.eq(self.high))
            .filter(alerts::Column::ClosedAt.gt(watch.clock.now_ms() - QUIET_MS))
            .all(watch.db.read())
            .await?;
        Ok(closed.iter().any(|alert| subject.is(alert)))
    }
}

/// What a service may use, on each server that it runs on.
struct Limits {
    memory_bytes: i64,
    /// `None` if it may use the whole server.
    cpu_milli: Option<i64>,
    /// From when on they count. Numbers of the version before say nothing about this one.
    since: i64,
}

impl Limits {
    /// `None` for what does not run. The parts of a Compose project have limits of their own, but are
    /// measured together, so nobody knows which one is near its limit.
    async fn of(watch: &Watch<'_>, service: &services::Model) -> Result<Option<Self>> {
        let limits = |memory_mb: u64, cpu_milli: Option<u64>, copies: u16, since: i64| Self {
            memory_bytes: memory_mb as i64 * MB * i64::from(copies),
            cpu_milli: cpu_milli.map(|cpu| cpu as i64 * i64::from(copies)),
            since,
        };
        match service.kind {
            ServiceKind::App => {
                let Some(id) = &service.live_deploy_id else { return Ok(None) };
                let live = deploys::Entity::find_by_id(id).one(watch.db.read()).await?;
                let Some(live) = live else { return Ok(None) };
                let settings = AppSettings::read(&live.settings.0)?;
                let db = watch.db.read();
                let copies = autoscale::copies_now(db, &service.id, &live.settings.0).await?;
                // All copies are measured together, so older numbers are of more or fewer.
                let chosen = autoscale::choice(db, &service.id).await?;
                let since = live.live_at.max(chosen.map(|choice| choice.at_ms)).unwrap_or_default();
                Ok(Some(limits(settings.memory_mb, settings.cpu_milli, copies, since)))
            }
            ServiceKind::Database => {
                let settings = databases::Settings::read(service)?;
                let of = settings.limits;
                let since = settings.restarted_at.unwrap_or_default();
                Ok((!settings.stopped).then(|| limits(of.memory_mb, of.cpu_milli, 1, since)))
            }
            ServiceKind::Compose | ServiceKind::Template => Ok(None),
        }
    }
}

/// All rules, first those of servers.
async fn rules(watch: &Watch<'_>) -> Result<[[Rule; 2]; 2]> {
    let stops = "When none is left, Linux stops apps on it.";
    let slow = "Its apps may be slow.";
    let of_servers = [
        Rule::load(watch, What::Memory, ["server.memory_high", "server.memory_ok"], stops).await?,
        Rule::load(watch, What::Cpu, ["server.cpu_high", "server.cpu_ok"], slow).await?,
    ];
    let stops = "It is stopped if it needs more than that. You can give it more in its settings.";
    let slow = "It may be slow. You can give it more in its settings.";
    let of_services = [
        Rule::load(watch, What::Memory, ["app.memory_high", "app.memory_ok"], stops).await?,
        Rule::load(watch, What::Cpu, ["app.cpu_high", "app.cpu_ok"], slow).await?,
    ];
    Ok([of_servers, of_services])
}

/// While nobody measures, nobody knows whether it is over.
pub async fn forget(watch: &Watch<'_>) -> Result<()> {
    for rule in rules(watch).await?.iter().flatten() {
        rule.known.forget(watch, |_| true).await?;
    }
    Ok(())
}

/// `servers` are those that answer.
pub async fn check(watch: &Watch<'_>, servers: &[servers::Model], meter: &Meter) -> Result<()> {
    let [of_servers, of_services] = rules(watch).await?;
    let servers_done = check_servers(watch, servers, &of_servers).await;
    servers_done.and(check_services(watch, meter, &of_services).await)
}

async fn check_servers(
    watch: &Watch<'_>,
    servers: &[servers::Model],
    [memory, cpu]: &[Rule; 2],
) -> Result<()> {
    for server in servers {
        let one = One::Server(server);
        let samples = usage_samples::Entity::find()
            .filter(usage_samples::Column::ServerId.eq(&server.id))
            .filter(usage_samples::Column::At.gte(watch.clock.now_ms() - LONGEST_MS))
            .order_by_asc(usage_samples::Column::At)
            .all(watch.db.usage())
            .await?;
        let Some(last) = samples.last() else { continue };
        let (all_memory, all_cpu) = (last.memory_total_bytes, last.cpu_total_milli);
        let used = |sample: &usage_samples::Model| Used {
            at: sample.at,
            cpu_milli: sample.cpu_milli,
            memory_bytes: sample.memory_bytes,
        };
        let samples: Vec<Used> = samples.iter().map(used).collect();
        memory.look(watch, one, &samples, all_memory.unwrap_or_default()).await?;
        cpu.look(watch, one, &samples, all_cpu.unwrap_or_default()).await?;
    }
    Ok(())
}

/// Whether it has limits that are watched.
async fn check_service(
    watch: &Watch<'_>,
    meter: &Meter,
    [memory, cpu]: [&Rule; 2],
    service: &services::Model,
) -> Result<bool> {
    let limits = match Limits::of(watch, service).await {
        Ok(Some(limits)) => limits,
        Ok(None) => return Ok(false),
        // One with settings that cannot be read must not hide the others.
        Err(error) => {
            tracing::warn!("the limits of {} are not known: {error}", service.id);
            return Ok(false);
        }
    };
    let one = One::Service(service);
    // Old versions that somebody opened and one-off commands have limits of their own.
    let live = service.live_deploy_id.as_deref();
    let samples = meter.used(&service.id, live, limits.since);
    memory.look(watch, one, samples, limits.memory_bytes).await?;
    if let Some(most) = limits.cpu_milli {
        cpu.look(watch, one, samples, most).await?;
    } else if cpu.known.has(&one.subject()) && active(watch, &service.id).await?.is_some() {
        let title = format!("{} may use more processor time", service.name);
        let text = "It has no limit of its own any more.".to_owned();
        let notice = notice(watch, cpu.fine, Level::Success, title, text);
        cpu.known.close(watch, &one.subject(), notice).await?;
    }
    Ok(true)
}

async fn check_services(watch: &Watch<'_>, meter: &Meter, [memory, cpu]: &[Rule; 2]) -> Result<()> {
    let db = watch.db.read();
    let mut quiet = stopped_apps(db).await?;
    quiet.extend(asleep_apps(db).await?);
    let mut watched = HashSet::new();
    let mut last = String::new();
    loop {
        // The parts of a Compose project are measured together, so they have no limit to compare.
        let some = services::Entity::find()
            .filter(services::Column::DeletedAt.is_null())
            .filter(services::Column::Kind.is_in([ServiceKind::App, ServiceKind::Database]))
            .filter(services::Column::Id.gt(&*last))
            .order_by_asc(services::Column::Id)
            .limit(SERVICES_AT_ONCE)
            .all(db)
            .await?;
        let Some(end) = some.last() else { break };
        last.clone_from(&end.id);
        for service in some.iter().filter(|service| !quiet.contains(&service.id)) {
            if check_service(watch, meter, [memory, cpu], service).await? {
                watched.insert(service.id.clone());
            }
        }
    }
    for rule in [memory, cpu] {
        for id in rule.known.services() {
            if watched.contains(id) && active(watch, id).await?.is_none() {
                watched.remove(id);
            }
        }
        let over = |alert: &alerts::Model| {
            alert.service_id.as_ref().is_none_or(|id| !watched.contains(id))
        };
        rule.known.forget(watch, over).await?;
    }
    Ok(())
}
