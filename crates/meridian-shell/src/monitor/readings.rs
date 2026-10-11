//! One reading of how busy the machine is, from what the kernel tells in
//! /proc and /sys: counters that only grow are kept from one reading to the
//! next, to tell how much they grew in between.

use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const CPU_SENSORS: [&str; 5] = [
    "k10temp",
    "zenpower",
    "coretemp",
    "x86_pkg_temp",
    "cpu_thermal",
];
const CPU_SENSOR_LABELS: [&str; 3] = ["Tctl", "Tdie", "Package id 0"];

/// How much of something there is, and how much of it is used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used {
    pub used: u64,
    pub total: u64,
}

impl Used {
    pub fn fraction(self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.used as f64 / self.total as f64
        }
    }
}

/// What one reading found; none of what the machine cannot tell.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sample {
    /// From 0 to 1, of the whole processor.
    pub cpu: Option<f64>,
    /// From 0 to 1, of each core.
    pub cores: Vec<f64>,
    pub memory: Option<Used>,
    pub swap: Option<Used>,
    /// From 0 to 1, of the graphics card with the most video memory.
    pub gpu: Option<f64>,
    pub vram: Option<Used>,
    /// In degrees Celsius.
    pub cpu_temperature: Option<f64>,
    pub gpu_temperature: Option<f64>,
    /// In bytes a second, over every interface but loopback.
    pub received: Option<f64>,
    pub sent: Option<f64>,
}

/// The counters of the reading before, to tell how much they grew.
#[derive(Debug, Clone, Default)]
pub struct Counters {
    cpu: Vec<(u64, u64)>,
    network: Option<(u64, u64)>,
    at: Option<Instant>,
}

/// Reads the machine as it is now.
pub fn read(before: &Counters) -> (Sample, Counters) {
    let now = Instant::now();
    let seconds = before
        .at
        .map(|at| now.duration_since(at).as_secs_f64())
        .filter(|seconds| *seconds > 0.0);
    let mut sample = Sample::default();
    let mut counters = Counters {
        at: Some(now),
        ..Counters::default()
    };

    if let Ok(stat) = fs::read_to_string("/proc/stat") {
        counters.cpu = cpu_ticks(&stat);
        let shares: Vec<f64> = counters
            .cpu
            .iter()
            .zip(&before.cpu)
            .map(|(now, before)| busy_share(*before, *now))
            .collect();
        if let Some((whole, cores)) = shares.split_first() {
            sample.cpu = Some(*whole);
            sample.cores = cores.to_vec();
        }
    }
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo") {
        (sample.memory, sample.swap) = memory(&meminfo);
    }
    if let Some(card) = graphics_card() {
        sample.gpu = read_number(&card.join("gpu_busy_percent")).map(|percent| percent / 100.0);
        sample.vram = read_number(&card.join("mem_info_vram_used"))
            .zip(read_number(&card.join("mem_info_vram_total")))
            .map(|(used, total)| Used {
                used: used as u64,
                total: total as u64,
            });
        sample.gpu_temperature = sensors_of(&card.join("hwmon"))
            .into_iter()
            .find_map(|sensor| temperature(&sensor, &["junction", "edge"]));
    }
    sample.cpu_temperature = cpu_temperature();
    if let Ok(dev) = fs::read_to_string("/proc/net/dev") {
        let bytes = network_bytes(&dev);
        if let (Some(seconds), Some(before)) = (seconds, before.network) {
            sample.received = Some(bytes.0.saturating_sub(before.0) as f64 / seconds);
            sample.sent = Some(bytes.1.saturating_sub(before.1) as f64 / seconds);
        }
        counters.network = Some(bytes);
    }
    (sample, counters)
}

fn cpu_ticks(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .take_while(|line| line.starts_with("cpu"))
        .map(|line| {
            let ticks: Vec<u64> = line
                .split_whitespace()
                .skip(1)
                .filter_map(|field| field.parse().ok())
                .collect();
            // Guests are counted in user and nice already.
            let all: u64 = ticks.iter().take(8).sum();
            let idle = ticks.get(3).copied().unwrap_or(0) + ticks.get(4).copied().unwrap_or(0);
            (all - idle, all)
        })
        .collect()
}

fn busy_share(before: (u64, u64), now: (u64, u64)) -> f64 {
    let all = now.1.saturating_sub(before.1);
    if all == 0 {
        return 0.0;
    }
    (now.0.saturating_sub(before.0) as f64 / all as f64).clamp(0.0, 1.0)
}

fn memory(meminfo: &str) -> (Option<Used>, Option<Used>) {
    let field = |name: &str| {
        meminfo.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?.strip_prefix(':')?;
            let kibibytes: u64 = rest.split_whitespace().next()?.parse().ok()?;
            Some(kibibytes * 1024)
        })
    };
    let memory = field("MemTotal")
        .zip(field("MemAvailable"))
        .map(|(total, free)| Used {
            used: total.saturating_sub(free),
            total,
        });
    let swap = field("SwapTotal")
        .zip(field("SwapFree"))
        .filter(|(total, _)| *total > 0)
        .map(|(total, free)| Used {
            used: total.saturating_sub(free),
            total,
        });
    (memory, swap)
}

fn network_bytes(dev: &str) -> (u64, u64) {
    dev.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(interface, _)| interface.trim() != "lo")
        .fold((0, 0), |(received, sent), (_, counters)| {
            let counters: Vec<u64> = counters
                .split_whitespace()
                .filter_map(|field| field.parse().ok())
                .collect();
            (
                received + counters.first().copied().unwrap_or(0),
                sent + counters.get(8).copied().unwrap_or(0),
            )
        })
}

fn graphics_card() -> Option<PathBuf> {
    fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("card") && !name.contains('-')
        })
        .map(|entry| entry.path().join("device"))
        .filter(|device| device.join("gpu_busy_percent").exists())
        .max_by_key(|device| read_number(&device.join("mem_info_vram_total")).unwrap_or(0.0) as u64)
}

fn cpu_temperature() -> Option<f64> {
    sensors_of(Path::new("/sys/class/hwmon"))
        .into_iter()
        .filter(|sensor| {
            fs::read_to_string(sensor.join("name"))
                .is_ok_and(|name| CPU_SENSORS.contains(&name.trim()))
        })
        .find_map(|sensor| temperature(&sensor, &CPU_SENSOR_LABELS))
}

fn sensors_of(folder: &Path) -> Vec<PathBuf> {
    let mut sensors: Vec<PathBuf> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    sensors.sort();
    sensors
}

fn temperature(sensor: &Path, labels: &[&str]) -> Option<f64> {
    let labelled = (1..=16).filter_map(|number| {
        let label = fs::read_to_string(sensor.join(format!("temp{number}_label"))).ok()?;
        let rank = labels.iter().position(|wanted| *wanted == label.trim())?;
        Some((rank, number))
    });
    let number = labelled.min().map_or(1, |(_, number)| number);
    read_number(&sensor.join(format!("temp{number}_input")))
        .map(|millidegrees| millidegrees / 1000.0)
}

fn read_number(path: &Path) -> Option<f64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_processor_is_as_busy_as_its_ticks_not_idle() {
        let before = cpu_ticks("cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 50 0 50 350 50 0 0 0 0 0\n");
        let now =
            cpu_ticks("cpu  200 0 200 1300 300 0 0 0 0 0\ncpu0 150 0 50 400 50 0 0 0 0 0\nintr 1");
        assert_eq!(now.len(), 2);
        assert!((busy_share(before[0], now[0]) - 0.2).abs() < 1e-9);
        assert!((busy_share(before[1], now[1]) - 100.0 / 150.0).abs() < 1e-9);
    }

    #[test]
    fn memory_available_counts_as_free() {
        let (memory, swap) = memory(
            "MemTotal:       16000000 kB\nMemFree:  1000 kB\nMemAvailable:   12000000 kB\n\
             SwapTotal:  0 kB\nSwapFree: 0 kB\n",
        );
        assert_eq!(
            memory,
            Some(Used {
                used: 4_000_000 * 1024,
                total: 16_000_000 * 1024
            })
        );
        assert_eq!(swap, None);
    }

    #[test]
    fn the_network_leaves_loopback_out() {
        let dev = "Inter-|   Receive |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n\
                   lo: 500 5 0 0 0 0 0 0 500 5 0 0 0 0 0 0\n\
                   enp4s0: 1000 10 0 0 0 0 0 0 300 3 0 0 0 0 0 0\n\
                   wlan0: 24 1 0 0 0 0 0 0 6 1 0 0 0 0 0 0\n";
        assert_eq!(network_bytes(dev), (1024, 306));
    }
}
