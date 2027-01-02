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
    // Files that Linux keeps in memory and gives back when an app needs the room. A container that
    // reads much is full of them, and is not stopped for it.
    let cached = |name: &str| {
        // In version 1 of Linux control groups, the plain name leaves out groups inside this one.
        let bytes = details.get(&format!("total_{name}")).or_else(|| details.get(name));
        bytes.copied().unwrap_or_default()
    };
    let cached = cached("inactive_file") + cached("active_file");
    let networks = stats.networks.unwrap_or_default();
    let cpu = stats.cpu_stats.and_then(|cpu| cpu.cpu_usage).and_then(|cpu| cpu.total_usage);
    Some(ContainerUsage {
        cpu_total_ns: cpu.unwrap_or_default(),
        memory_bytes: memory.usage?.saturating_sub(cached),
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
    let swap = bytes("SwapTotal").unwrap_or_default();
    Some(ServerUsage {
        cpu_busy_ns: (user + nice + system + irq + softirq + steal) * TICK_NS,
        cpu_idle_ns: (idle + waiting) * TICK_NS,
        memory_total_bytes: total,
        memory_used_bytes: total.saturating_sub(bytes("MemAvailable")?),
        swap_total_bytes: swap,
        swap_used_bytes: swap.saturating_sub(bytes("SwapFree").unwrap_or(swap)),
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
        assert_eq!((usage.swap_total_bytes, usage.swap_used_bytes), (0, 0), "it has no swap");
        let swap = format!("{meminfo}SwapCached:  9 kB\nSwapTotal:  500 kB\nSwapFree:  380 kB\n");
        let usage = of_server(stat, &swap).unwrap();
        assert_eq!((usage.swap_total_bytes, usage.swap_used_bytes), (500 * 1024, 120 * 1024));
        assert_eq!(of_server("", ""), None);
        assert_eq!(of_server(stat, "MemTotal: many kB"), None);
    }

    #[test]
    fn cached_files_do_not_count_as_memory() {
        // The name of the number differs between the two versions of Linux control groups.
        for start in ["", "total_"] {
            let cached = |name: &str, bytes| (format!("{start}{name}_file"), bytes);
            let memory = ContainerMemoryStats {
                usage: Some(1000),
                // Files that are read again and again are "active".
                stats: Some(HashMap::from([cached("inactive", 100), cached("active", 200)])),
                ..Default::default()
            };
            let stats = ContainerStatsResponse { memory_stats: Some(memory), ..Default::default() };
            assert_eq!(of_container(Default::default(), stats).unwrap().memory_bytes, 700);
        }
        assert_eq!(of_container(Default::default(), Default::default()), None);
    }
}
