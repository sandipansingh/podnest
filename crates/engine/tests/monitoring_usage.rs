//! What apps and servers use, measured once a minute.

mod monitoring_common;

use std::{sync::atomic::Ordering, time::Duration};

use monitoring_common::{GB, Install};
use podnest_db::{
    entities::usage_samples,
    sea_orm::{EntityTrait, QueryOrder},
    testing::both,
};
use podnest_engine::host::{ContainerUsage, ServerUsage};

const SECOND: u64 = 1_000_000_000;

fn container(id: &str, service_id: &str, cpu_seconds: u64) -> ContainerUsage {
    ContainerUsage {
        id: id.into(),
        name: format!("podnest-{id}"),
        labels: [("dev.podnest.service".into(), service_id.into())].into(),
        cpu_total_ns: cpu_seconds * SECOND,
        memory_bytes: 1000,
        net_in: 20,
        net_out: 3,
    }
}

fn uses(install: &Install, containers: Vec<ContainerUsage>) {
    *install.host.usage.lock().unwrap() = Some(containers);
}

async fn all(install: &Install) -> Vec<usage_samples::Model> {
    let samples = usage_samples::Entity::find().order_by_asc(usage_samples::Column::At);
    samples.all(install.db.usage()).await.unwrap()
}

async fn of_service(install: &Install) -> Vec<usage_samples::Model> {
    all(install).await.into_iter().filter(|sample| sample.service_id.is_some()).collect()
}

async fn cpu(install: &Install) -> Vec<i64> {
    of_service(install).await.iter().map(|sample| sample.cpu_milli).collect()
}

#[tokio::test]
async fn an_app_is_measured_over_the_last_minute() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        uses(&install, vec![container("a", &id, 500)]);
        install.minute().await;
        assert!(of_service(&install).await.is_empty(), "one reading says nothing about the CPU");

        // Half a core for a minute.
        let later = ContainerUsage { net_in: 70, net_out: 10, ..container("a", &id, 530) };
        uses(&install, vec![later]);
        install.minute().await;
        let samples = of_service(&install).await;
        let [sample] = &samples[..] else { panic!("{samples:?}") };
        assert_eq!((sample.service_id.as_ref(), sample.server_id.as_ref()), (Some(&id), None));
        assert_eq!((sample.cpu_milli, sample.memory_bytes), (500, 1000));
        assert_eq!((sample.net_in, sample.net_out), (50, 7));
    })
    .await;
}

#[tokio::test]
async fn all_containers_of_an_app_count_together() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        let mut other = container("x", "", 0);
        other.labels.clear();
        uses(&install, vec![container("a", &id, 60), other.clone()]);
        install.minute().await;
        // `b` was started since then.
        uses(&install, vec![container("a", &id, 66), container("b", &id, 6), other]);
        install.minute().await;
        let samples = of_service(&install).await;
        assert_eq!(samples.len(), 1);
        assert_eq!((samples[0].cpu_milli, samples[0].memory_bytes), (200, 2000));
    })
    .await;
}

/// Runs on each of two servers, whose network counters are far apart.
fn copy(id: &str, service_id: &str, cpu_seconds: u64, net: u64) -> Vec<ContainerUsage> {
    let memory_bytes = 400_000_000;
    let (net_in, net_out) = (net, 2 * net);
    vec![ContainerUsage { memory_bytes, net_in, net_out, ..container(id, service_id, cpu_seconds) }]
}

async fn traffic(install: &Install) -> Vec<(i64, i64)> {
    of_service(install).await.iter().map(|sample| (sample.net_in, sample.net_out)).collect()
}

#[tokio::test]
async fn an_app_on_two_servers_counts_as_one() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        let second = install.add_copy().await;
        for minute in 0..3 {
            uses(&install, copy("a", &id, 6 * minute, 10 * GB + 100 * minute));
            *second.usage.lock().unwrap() = Some(copy("b", &id, 12 * minute, GB + 10 * minute));
            install.minute().await;
        }
        let samples = of_service(&install).await;
        assert_eq!(samples.len(), 2, "one for each minute: {samples:?}");
        for sample in &samples {
            assert_eq!((sample.cpu_milli, sample.memory_bytes), (300, 800_000_000));
        }
        // Only what really came and went, and not the distance between the two counters.
        assert_eq!(traffic(&install).await, [(110, 220), (220, 440)]);
    })
    .await;
}

#[tokio::test]
async fn a_server_that_does_not_answer_makes_no_traffic() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        let second = install.add_copy().await;
        for minute in 0..5 {
            uses(&install, copy("a", &id, 0, GB + 100 * minute));
            let answers = (minute != 2).then(|| copy("b", &id, 0, 10 * GB + 10 * minute));
            *second.usage.lock().unwrap() = answers;
            install.minute().await;
        }
        let all = traffic(&install).await;
        // What it did meanwhile is counted when it answers again.
        assert_eq!(all, [(110, 220), (210, 420), (330, 660), (440, 880)]);

        // `engine` starts again while the second server is away. What that one counted before is old.
        *install.meter.lock().await = Default::default();
        for minute in 5..9 {
            uses(&install, copy("a", &id, 0, GB + 100 * minute));
            let answers = (minute > 6).then(|| copy("b", &id, 0, 10 * GB + 10 * minute));
            *second.usage.lock().unwrap() = answers;
            install.minute().await;
        }
        let all = traffic(&install).await;
        assert_eq!(all[4..], [(100, 200), (200, 400), (310, 620)]);
    })
    .await;
}

#[tokio::test]
async fn a_restart_does_not_look_like_a_peak() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        for seconds in [6000, 6006, 3] {
            uses(&install, vec![container("a", &id, seconds)]);
            install.minute().await;
        }
        assert_eq!(cpu(&install).await, [100, 50]);
    })
    .await;
}

#[tokio::test]
async fn a_missed_reading_is_spread_over_the_time_it_took() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        uses(&install, vec![container("a", &id, 0)]);
        install.minute().await;
        *install.host.usage.lock().unwrap() = None;
        install.minute().await;
        uses(&install, vec![container("a", &id, 12)]);
        install.minute().await;
        assert_eq!(cpu(&install).await, [100]);
    })
    .await;
}

#[tokio::test]
async fn a_server_is_measured_too() {
    both(async |db| {
        let install = Install::new(db).await;
        // Four cores, of which one was busy.
        for (cpu_busy_ns, cpu_idle_ns) in [(5, 5), (65, 185)] {
            *install.host.server_usage.lock().unwrap() = ServerUsage {
                cpu_busy_ns: cpu_busy_ns * SECOND,
                cpu_idle_ns: cpu_idle_ns * SECOND,
                memory_total_bytes: 8 * GB,
                memory_used_bytes: 3 * GB,
                swap_total_bytes: 2 * GB,
                swap_used_bytes: GB,
            };
            install.minute().await;
        }
        let samples = all(&install).await;
        let [sample] = &samples[..] else { panic!("{samples:?}") };
        assert_eq!(sample.server_id.as_ref(), Some(&install.server_id));
        assert_eq!((sample.cpu_milli, sample.memory_bytes), (1000, 3 * GB as i64));
        assert_eq!(sample.disk_bytes, 40 * GB as i64);
        // 240 seconds busy or idle in a minute are four cores.
        assert_eq!(sample.cpu_total_milli, Some(4000));
        assert_eq!(sample.memory_total_bytes, Some(8 * GB as i64));
        assert_eq!(sample.disk_total_bytes, Some(100 * GB as i64));
        let swap = (sample.swap_bytes, sample.swap_total_bytes);
        assert_eq!(swap, (Some(GB as i64), Some(2 * GB as i64)));
    })
    .await;
}

#[tokio::test]
async fn nothing_is_measured_while_it_is_off_or_the_server_is_lost() {
    both(async |db| {
        let install = Install::new(db).await;
        let id = install.service_id.clone();
        install.switch(false).await;
        install.minute().await;
        install.switch(true).await;
        install.set_server("offline").await;
        install.minute().await;
        assert_eq!(install.host.measured.load(Ordering::SeqCst), 0);
        assert!(all(&install).await.is_empty());

        // What was read before a break is forgotten.
        install.set_server("online").await;
        uses(&install, vec![container("a", &id, 0)]);
        install.minute().await;
        install.switch(false).await;
        install.minute().await;
        install.switch(true).await;
        install.minute().await;
        assert!(all(&install).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn old_numbers_are_deleted() {
    both(async |db| {
        let install = Install::new(db).await;
        install.minute().await;
        install.minute().await;
        let old = all(&install).await;
        assert_eq!(old.len(), 1);
        install.clock.advance(Duration::from_secs(31 * 24 * 60 * 60));
        install.minute().await;
        let new = all(&install).await;
        assert!(new.iter().all(|sample| sample.id != old[0].id), "{new:?}");
    })
    .await;
}
