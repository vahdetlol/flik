//! https://docs.kernel.org/gpu/drm-usage-stats.html
//! One /proc walk for all active DRM devices. Never open arbitrary fdinfo:
//! the Xe driver's show_fdinfo can acquire a runtime PM reference.

use super::sysfs::Adapter;
use crate::model::gpu::{GpuActivity, GpuDevice, GpuDriver, GpuProcess, GpuStatus};
use rustix::fs::{RawDir, readlinkat_raw};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs::{self, File},
    io::{self, Read},
    mem::MaybeUninit,
    str,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Clients {
    sampled_at: Option<Instant>,
    by_id: BTreeMap<u64, Client>,
    unified_video: bool,
    read_error: Option<String>,
}

struct Client {
    pid: u32,
    engines: BTreeMap<String, Counter>,
}

#[derive(Default)]
struct Counter {
    busy_ns: Option<u64>,
    cycles: Option<u64>,
    total_cycles: Option<u64>,
    capacity: Option<u64>,
}

impl Counter {
    fn percent(&self, old: &Self, elapsed_ns: u128) -> Option<f64> {
        let capacity = self.capacity.unwrap_or(1);
        if capacity == 0 || capacity != old.capacity.unwrap_or(1) {
            return None;
        }
        let (busy, total) = if let (Some(cycles), Some(total)) = (self.cycles, self.total_cycles) {
            // Xe reports both counters in the same GPU clock domain.
            (
                cycles.checked_sub(old.cycles?)?,
                total.checked_sub(old.total_cycles?)? as f64,
            )
        } else {
            (self.busy_ns?.checked_sub(old.busy_ns?)?, elapsed_ns as f64)
        };
        (total > 0.0).then(|| 100.0 * busy as f64 / total / capacity as f64)
    }
}

fn parse(data: &str, adapter: &Adapter, pid: u32) -> Option<(u64, Client)> {
    let mut id = None;
    let mut driver = None;
    let mut engines = BTreeMap::<String, Counter>::new();
    for line in data.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "drm-client-id" => id = value.parse().ok(),
            "drm-driver" => driver = Some(value),
            "drm-pdev" if value != adapter.address => return None,
            _ => {
                let Some((prefix, name)) = [
                    "drm-engine-capacity-",
                    "drm-engine-",
                    "drm-total-cycles-",
                    "drm-cycles-",
                ]
                .iter()
                .find_map(|&p| key.strip_prefix(p).map(|n| (p, n))) else {
                    continue;
                };
                let counter = match engines.get_mut(name) {
                    Some(counter) => counter,
                    None => engines.entry(name.to_owned()).or_default(),
                };
                match prefix {
                    "drm-engine-capacity-" => counter.capacity = Some(value.parse().ok()?),
                    "drm-engine-" => {
                        counter.busy_ns = Some(value.strip_suffix("ns")?.trim().parse().ok()?);
                    }
                    "drm-total-cycles-" => counter.total_cycles = Some(value.parse().ok()?),
                    _ => counter.cycles = Some(value.parse().ok()?),
                }
            }
        }
    }
    if !matches!(
        (adapter.driver, driver?),
        (GpuDriver::Amdgpu, "amdgpu") | (GpuDriver::I915, "i915") | (GpuDriver::Xe, "xe")
    ) || engines.is_empty()
    {
        return None;
    }
    Some((id?, Client { pid, engines }))
}

pub(super) fn scan(adapters: &[Adapter], pids: &[u32], errors: &mut Vec<String>) -> Vec<Clients> {
    let mut samples = Vec::with_capacity(adapters.len());
    let mut targets = BTreeMap::new();
    for (index, adapter) in adapters.iter().enumerate() {
        let mut clients = Clients::default();
        if adapter.driver != GpuDriver::Nvidia && adapter.status().ok() == Some(GpuStatus::Active) {
            if adapter.driver == GpuDriver::Amdgpu {
                // VCN 4+ reuses the enc ring for both operations.
                clients.unified_video =
                    fs::read_to_string(adapter.path.join("ip_discovery/die/0/UVD/0/major"))
                        .ok()
                        .and_then(|s| s.trim().parse::<u32>().ok())
                        .is_some_and(|v| v >= 4);
            }
            for node in &adapter.nodes {
                targets.insert(node.as_str(), index);
            }
        }
        samples.push(clients);
    }
    if targets.is_empty() {
        return samples;
    }
    const BUDGET: Duration = Duration::from_millis(75);
    const TIMEOUT: &str = "DRM süreç taraması zaman sınırına ulaştı, sonuçlar kısmi";
    let start = Instant::now();
    // A failed process sample must not disable GPU sampling.
    let fallback;
    let pids = if pids.is_empty() {
        let proc = match fs::read_dir("/proc") {
            Ok(dir) => dir,
            Err(e) => {
                errors.push(format!("/proc: {e}"));
                return samples;
            }
        };
        fallback = proc
            .take_while(|_| start.elapsed() <= BUDGET)
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
            .collect::<Vec<_>>();
        if start.elapsed() > BUDGET {
            errors.push(TIMEOUT.into());
            return samples;
        }
        fallback.as_slice()
    } else {
        pids
    };

    // A descriptor can point anywhere. Read at most one byte more than the
    // longest candidate so a truncated link can never match a DRM node.
    const PREFIX: &[u8] = b"/dev/dri/";
    let longest = targets.keys().map(|node| node.len()).max().unwrap_or(0);
    let mut link = vec![0_u8; PREFIX.len() + longest + 1];
    let mut dir_buffer = [MaybeUninit::uninit(); 8192];
    let mut path = String::with_capacity(48);
    let mut data = String::new();
    'processes: for &pid in pids {
        if start.elapsed() > BUDGET {
            errors.push(TIMEOUT.into());
            break;
        }
        path.clear();
        let _ = write!(path, "/proc/{pid}/fd");
        let Ok(dir) = File::open(&path) else { continue };
        let mut fds = RawDir::new(&dir, &mut dir_buffer);
        while let Some(entry) = fds.next() {
            if start.elapsed() > BUDGET {
                errors.push(TIMEOUT.into());
                break 'processes;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => break,
            };
            let fd = entry.file_name();
            if fd.to_bytes().starts_with(b".") {
                continue;
            }
            let Ok(n) = readlinkat_raw(&dir, fd, link.as_mut_slice()) else {
                continue;
            };
            let Some(node) = link[..n]
                .strip_prefix(PREFIX)
                .and_then(|s| str::from_utf8(s).ok())
            else {
                continue;
            };
            let Some(&index) = targets.get(node) else { continue };
            let adapter = &adapters[index];
            if adapter.status().ok() != Some(GpuStatus::Active) {
                continue;
            }
            let Ok(number) = fd.to_str() else { continue };
            path.clear();
            let _ = write!(path, "/proc/{pid}/fdinfo/{number}");
            data.clear();
            if let Err(e) = File::open(&path).and_then(|mut file| file.read_to_string(&mut data)) {
                if e.kind() != io::ErrorKind::NotFound {
                    samples[index]
                        .read_error
                        .get_or_insert_with(|| format!("fdinfo ({pid}): {e}"));
                }
                continue;
            }
            if let Some((id, client)) = parse(&data, adapter, pid) {
                // dup/fork can expose a client through many descriptors. Give
                // a shared client to the lowest visible PID exactly once.
                samples[index]
                    .by_id
                    .entry(id)
                    .and_modify(|seen| seen.pid = seen.pid.min(pid))
                    .or_insert(client);
            }
        }
    }
    samples
}

type Loads<'a> = BTreeMap<&'a str, f64>;

fn activity(loads: &Loads<'_>, unified: bool) -> GpuActivity {
    // Different engine classes can run concurrently. Take the busiest class
    // after summing clients of the same class and normalizing by capacity.
    let peak = |names: &[&str]| {
        loads
            .iter()
            .filter(|(name, _)| names.is_empty() || names.contains(name))
            .map(|(_, &load)| load.min(100.0) as f32)
            .reduce(f32::max)
    };
    GpuActivity {
        usage_percent: peak(&[]),
        encoder_percent: if unified {
            None
        } else {
            peak(&["enc", "enc_1"])
        },
        decoder_percent: if unified { None } else { peak(&["dec"]) },
        video_percent: if unified {
            peak(&["enc", "dec"])
        } else {
            peak(&["video", "vcs"])
        },
    }
}

impl Clients {
    pub fn update(&mut self, current: Self, now: Instant, device: &mut GpuDevice) {
        let previous = std::mem::replace(self, current);
        self.sampled_at = Some(now);
        if let Some(error) = self.read_error.take() {
            device.errors.push(error);
        }
        let Some(dt) = previous
            .sampled_at
            .and_then(|time| now.checked_duration_since(time))
        else {
            return;
        };
        if dt.is_zero() {
            return;
        }
        let mut total = Loads::new();
        let mut processes = BTreeMap::<u32, Loads<'_>>::new();
        for (id, client) in &self.by_id {
            let Some(old) = previous.by_id.get(id) else {
                continue;
            };
            if old.pid != client.pid {
                continue;
            }
            for (name, counter) in &client.engines {
                let Some(baseline) = old.engines.get(name) else {
                    continue;
                };
                let Some(load) = counter.percent(baseline, dt.as_nanos()) else {
                    continue;
                };
                *total.entry(name).or_default() += load;
                *processes
                    .entry(client.pid)
                    .or_default()
                    .entry(name)
                    .or_default() += load;
            }
        }
        if total.is_empty() {
            return;
        }
        let mut estimate = activity(&total, self.unified_video);
        let m = &mut device.metrics;
        m.usage_is_estimate = m.activity.usage_percent.is_none();
        estimate.usage_percent = m.activity.usage_percent.or(estimate.usage_percent);
        m.activity = estimate;
        device.processes = Some(
            processes
                .into_iter()
                .map(|(pid, loads)| GpuProcess {
                    pid,
                    activity: activity(&loads, self.unified_video),
                })
                .collect(),
        );
    }
}
