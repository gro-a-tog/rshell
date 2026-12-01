//! Read-only Linux system measurements. Sampling runs outside the UI thread.

use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const REFRESH: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    pub cpu: Option<u8>,
    pub memory: Option<(u64, u64)>,
    pub swap: Option<(u64, u64)>,
    pub receive: Option<u64>,
    pub transmit: Option<u64>,
    pub cpu_temperature: Option<f32>,
    pub gpu_temperature: Option<f32>,
    pub gpu_busy: Option<u8>,
}

#[derive(Default)]
struct Counters {
    cpu: Option<(u64, u64)>,
    network: Option<(u64, u64)>,
    time: Option<Instant>,
}

impl Counters {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
    fn sample(&mut self) -> Sample {
        let now = Instant::now();
        let cpu = fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|body| cpu_counters(&body));
        let network = network_counters(Path::new("/sys/class/net"));
        let (memory, swap) = fs::read_to_string("/proc/meminfo")
            .map(|body| memory_used(&body))
            .unwrap_or_default();
        let (cpu_temperature, gpu_temperature, gpu_busy) = hardware(Path::new("/sys/class/hwmon"));
        let usage = match (self.cpu, cpu) {
            (Some((total_before, idle_before)), Some((total, idle))) => total
                .checked_sub(total_before)
                .filter(|delta| *delta > 0)
                .zip(idle.checked_sub(idle_before))
                .map(|(delta, idle_delta)| {
                    ((1. - idle_delta.min(delta) as f64 / delta as f64) * 100.).round() as u8
                }),
            _ => None,
        };
        let rates = match (self.time, self.network, network) {
            (Some(before), Some((old_rx, old_tx)), Some((rx, tx))) => {
                let elapsed = (now - before).as_secs_f64();
                (rate(old_rx, rx, elapsed), rate(old_tx, tx, elapsed))
            }
            _ => (None, None),
        };
        self.cpu = cpu;
        self.network = network;
        self.time = Some(now);

        Sample {
            cpu: usage,
            memory,
            swap,
            receive: rates.0,
            transmit: rates.1,
            cpu_temperature,
            gpu_temperature,
            gpu_busy,
        }
    }
}

fn cpu_counters(body: &str) -> Option<(u64, u64)> {
    let mut fields = body.lines().next()?.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    // Guest time is already included in user and nice.
    let ticks: Vec<u64> = fields
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let idle = ticks.get(3)?.checked_add(*ticks.get(4).unwrap_or(&0))?;
    let total = ticks.into_iter().try_fold(0_u64, u64::checked_add)?;
    Some((total, idle))
}

type MemoryUsage = (Option<(u64, u64)>, Option<(u64, u64)>);

fn memory_used(body: &str) -> MemoryUsage {
    let value = |name: &str| {
        body.lines()
            .find_map(|line| line.strip_prefix(name))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let used = |total, available| {
        let total = value(total)?;
        Some((total.saturating_sub(value(available)?), total))
    };
    (
        used("MemTotal:", "MemAvailable:"),
        used("SwapTotal:", "SwapFree:"),
    )
}

fn rate(previous: u64, current: u64, elapsed: f64) -> Option<u64> {
    (elapsed > 0.).then_some(())?;
    Some((current.checked_sub(previous)? as f64 / elapsed).round() as u64)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn read_number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn network_counters(root: &Path) -> Option<(u64, u64)> {
    let mut counters: Option<(u64, u64)> = None;
    for interface in fs::read_dir(root).ok()?.flatten() {
        let path = interface.path();
        // Physical interfaces avoid counting a bridge or VPN and its uplink twice.
        if !path.join("device").exists() {
            continue;
        }
        if let (Some(rx), Some(tx)) = (
            read_number::<u64>(&path.join("statistics/rx_bytes")),
            read_number::<u64>(&path.join("statistics/tx_bytes")),
        ) {
            let (total_rx, total_tx) = counters.unwrap_or_default();
            counters = Some((total_rx.saturating_add(rx), total_tx.saturating_add(tx)));
        }
    }
    counters
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
fn hardware(root: &Path) -> (Option<f32>, Option<f32>, Option<u8>) {
    let Ok(entries) = fs::read_dir(root) else {
        return (None, None, None);
    };
    let mut cpu = None::<f32>;
    let mut gpu = None::<f32>;
    let mut gpu_busy = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(name) = fs::read_to_string(path.join("name")) else {
            continue;
        };
        let readings = match name.trim() {
            "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" => &mut cpu,
            "amdgpu" | "nouveau" | "i915" | "xe" => {
                gpu_busy = gpu_busy.or_else(|| {
                    read_number::<u8>(&path.join("device/gpu_busy_percent"))
                        .filter(|value| *value <= 100)
                });
                &mut gpu
            }
            _ => continue,
        };
        let Some(hottest) = fs::read_dir(&path)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("temp") && name.ends_with("_input")
            })
            .filter_map(|entry| read_number::<i32>(&entry.path()))
            .filter(|temperature| (-20_000..=150_000).contains(temperature))
            .max()
        else {
            continue;
        };
        let temperature = hottest as f32 / 1000.;
        *readings = Some(readings.map_or(temperature, |previous| previous.max(temperature)));
    }
    (cpu, gpu, gpu_busy)
}

/// Sample the system once per second. Fails when the OS refuses the sampling
/// thread.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
pub fn watch() -> crate::Result<async_channel::Receiver<Sample>> {
    let (tx, rx) = async_channel::bounded(1);
    thread::Builder::new()
        .name(crate::services::thread_name::SENSORS.into())
        .spawn(move || {
            let mut counters = Counters::default();
            while tx.send_blocking(counters.sample()).is_ok() {
                thread::sleep(REFRESH);
                if tx.is_closed() {
                    break;
                }
            }
        })?;
    Ok(rx)
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_sensors_cpu_counters_and_memory_used_exclude_guest_and_use_available()
    -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            cpu_counters("cpu 100 10 20 90 5 1 2 3 50 10"),
            Some((231, 95))
        );
        assert_eq!(
            memory_used("MemTotal: 80 kB\nMemAvailable: 30 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB"),
            (Some((50 * 1024, 80 * 1024)), Some((0, 0)))
        );

        Ok(())
    }

    #[test]
    fn test_services_sensors_rate_counter_reset_has_no_spike() -> Result<()> {
        // -- Exec & Check
        assert_eq!(rate(1000, 3000, 2.), Some(1000));
        assert_eq!(rate(3000, 1000, 1.), None);

        Ok(())
    }
}

// endregion: --- Tests
