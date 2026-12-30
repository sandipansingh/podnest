//! Reads how much a container or the server uses.

use bollard::models::ContainerStatsResponse;

use super::{ContainerUsage, ServerUsage};

/// `/proc/stat` counts in hundredths of a second, on every Linux.
const TICK_NS: u64 = 10_000_000;

/// Fills in the numbers. `None` if the container stopped meanwhile, because Docker then sends empty
/// ones.
pub fn of_container(
    container: ContainerUsage,
    stats: ContainerStatsResponse,
) -> Option<ContainerUsage> {
    let memory = stats.memory_stats?;
    let details = memory.stats.unwrap_or_default();
    // Under these names in version 2 and version 1 of Linux control groups.
    let cached = details.get("inactive_file").or_else(|| details.get("total_inactive_file"));
    let networks = stats.networks.unwrap_or_default();
    let cpu = stats.cpu_stats.and_then(|cpu| cpu.cpu_usage).and_then(|cpu| cpu.total_usage);
    Some(ContainerUsage {
        cpu_total_ns: cpu.unwrap_or_default(),
        memory_bytes: memory.usage?.saturating_sub(cached.copied().unwrap_or_default()),
        net_in: networks.values().filter_map(|network| network.rx_bytes).sum(),
        net_out: networks.values().filter_map(|network| network.tx_bytes).sum(),
        ..container
    })
}

/// From the files `/proc/stat` and `/proc/meminfo`. Inside a container they still describe the
/// whole server.
pub fn of_server(stat: &str, meminfo: &str) -> Option<ServerUsage> {
    let cpu = stat.lines().find_map(|line| line.strip_prefix("cpu "))?;
    let cpu: Vec<u64> = cpu.split_whitespace().map_while(|number| number.parse().ok()).collect();
    // The guest numbers at the end are already part of the first two.
    let [user, nice, system, idle, waiting, irq, softirq, steal, ..] = cpu[..] else { return None };
    let bytes = |name: &str| -> Option<u64> {
        let line = meminfo.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
    };
    let total = bytes("MemTotal")?;
    Some(ServerUsage {
        cpu_busy_ns: (user + nice + system + irq + softirq + steal) * TICK_NS,
        cpu_idle_ns: (idle + waiting) * TICK_NS,
        memory_total_bytes: total,
        memory_used_bytes: total.saturating_sub(bytes("MemAvailable")?),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bollard::models::ContainerMemoryStats;

    use super::*;

    #[test]
    fn the_servers_numbers_are_read() {
        let stat = "cpu  100 20 30 4000 50 6 7 8 9 0\ncpu0 1 1 1 1 1 1 1 1 0 0\n";
        let meminfo = "MemTotal:  1000 kB\nMemFree:  100 kB\nMemAvailable:  600 kB\n";
        let usage = of_server(stat, meminfo).unwrap();
        // user, nice, system, irq, softirq and steal. The guest time is already part of user.
        assert_eq!(usage.cpu_busy_ns, 171 * 10_000_000);
        assert_eq!(usage.cpu_idle_ns, 4050 * 10_000_000);
        assert_eq!(usage.memory_total_bytes, 1000 * 1024);
        assert_eq!(usage.memory_used_bytes, 400 * 1024);
        assert_eq!(of_server("", ""), None);
        assert_eq!(of_server(stat, "MemTotal: many kB"), None);
    }

    #[test]
    fn cached_files_do_not_count_as_memory() {
        // The name of the number differs between the two versions of Linux control groups.
        for cache in ["inactive_file", "total_inactive_file"] {
            let memory = ContainerMemoryStats {
                usage: Some(1000),
                stats: Some(HashMap::from([(cache.to_owned(), 300)])),
                ..Default::default()
            };
            let stats = ContainerStatsResponse { memory_stats: Some(memory), ..Default::default() };
            assert_eq!(of_container(Default::default(), stats).unwrap().memory_bytes, 700);
        }
        assert_eq!(of_container(Default::default(), Default::default()), None);
    }
}
