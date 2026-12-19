//! Passive PCI discovery, runtime power checks and driver-specific sensors.

use crate::model::gpu::{GpuDevice, GpuDriver, GpuStatus};
use std::{
    fs,
    io::{self, BufRead, BufReader},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    str::FromStr,
    time::Instant,
};

#[derive(Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Adapter {
    pub address: String,
    pub driver: GpuDriver,
    pub path: PathBuf,
    pub nodes: Vec<String>,
    inode: u64,
}

fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
}

fn entries(path: &Path) -> io::Result<Vec<String>> {
    let dir = match fs::read_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    dir.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

pub(super) fn discover(errors: &mut Vec<String>) -> io::Result<Vec<Adapter>> {
    // These links resolve to the same PCI device as /sys/class/drm/cardN/device.
    // This also finds NVIDIA cards without KMS and avoids counting connectors,
    // render nodes and primary nodes as separate GPUs.
    let mut adapters = Vec::new();
    let mut failure = None;
    for (driver, name) in [
        (GpuDriver::Amdgpu, "amdgpu"),
        (GpuDriver::I915, "i915"),
        (GpuDriver::Xe, "xe"),
        (GpuDriver::Nvidia, "nvidia"),
    ] {
        let root = Path::new("/sys/bus/pci/drivers").join(name);
        let addresses = match entries(&root) {
            Ok(entries) => entries,
            Err(e) => {
                errors.push(format!("{}: {e}", root.display()));
                failure = Some(e);
                continue;
            }
        };
        for address in addresses {
            if !address.contains(':') || !address.contains('.') {
                continue;
            }
            let path = root.join(&address);
            let inode = match fs::symlink_metadata(&path) {
                Ok(meta) => meta.ino(),
                Err(e) => {
                    errors.push(format!("{address}: {e}"));
                    failure = Some(e);
                    continue;
                }
            };
            let mut nodes = entries(&path.join("drm")).unwrap_or_else(|e| {
                errors.push(format!("{address}/drm: {e}"));
                Vec::new()
            });
            nodes.retain(|n| numbered(n, "card") || numbered(n, "renderD"));
            nodes.sort();
            adapters.push(Adapter {
                address,
                driver,
                path,
                nodes,
                inode,
            });
        }
    }
    if adapters.is_empty()
        && let Some(error) = failure
    {
        return Err(error);
    }
    adapters.sort();
    Ok(adapters)
}

pub(in crate::collectors) fn power_status(path: &Path) -> io::Result<GpuStatus> {
    match fs::read_to_string(path.join("power/runtime_status")) {
        Ok(status) => match status.trim() {
            "active" => return Ok(GpuStatus::Active),
            "suspended" => return Ok(GpuStatus::Suspended),
            "suspending" | "resuming" => return Ok(GpuStatus::Transitioning),
            "unsupported" => {}
            other => return Err(io::Error::other(format!("runtime_status: {other}"))),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // Some kernels lack runtime PM. Only poll a confirmed D0 device.
    match fs::read_to_string(path.join("power_state"))?.trim() {
        "D0" => Ok(GpuStatus::Active),
        "D1" | "D2" | "D3hot" | "D3cold" => Ok(GpuStatus::Suspended),
        _ => Ok(GpuStatus::Unknown),
    }
}

impl Adapter {
    pub fn runtime_d3_disabled(&self) -> bool {
        let path = Path::new("/proc/driver/nvidia/gpus")
            .join(&self.address)
            .join("power");
        // Unknown or missing power information must allow runtime suspend.
        fs::read_to_string(path).is_ok_and(|power| {
            power.lines().any(|line| {
                line.strip_prefix("Runtime D3 status:")
                    .is_some_and(|status| status.split_whitespace().next() == Some("Disabled"))
            })
        })
    }

    pub fn sample_status(&self, errors: &mut Vec<String>) -> GpuStatus {
        self.status().unwrap_or_else(|error| {
            errors.push(format!("runtime PM: {error}"));
            GpuStatus::Unknown
        })
    }

    pub fn status(&self) -> io::Result<GpuStatus> {
        power_status(&self.path)
    }

    pub fn name(&self) -> String {
        // Only static metadata here. Reading VBIOS or a vendor API for a
        // sleeping card's name can wake it.
        let id = |field: &str| {
            fs::read_to_string(self.path.join(field))
                .ok()
                .map(|s| s.trim().trim_start_matches("0x").to_owned())
        };
        let vendor = id("vendor").unwrap_or_default();
        let device = id("device").unwrap_or_default();
        if self.driver == GpuDriver::Amdgpu
            && let Some(revision) = id("revision")
            && let Some(name) = amd_name(&device, &revision)
        {
            return name;
        }
        if let Ok(data) = fs::read_to_string(format!("/run/udev/data/+pci:{}", self.address))
            && let Some(name) = data
                .lines()
                .find_map(|s| s.strip_prefix("E:ID_MODEL_FROM_DATABASE="))
            && !name.is_empty()
        {
            return name.to_owned();
        }
        if let Some(name) = pci_name(&vendor, &device) {
            return name;
        }
        let brand = match self.driver {
            GpuDriver::Amdgpu => "AMD",
            GpuDriver::Nvidia => "NVIDIA",
            GpuDriver::I915 | GpuDriver::Xe => "Intel",
        };
        format!(
            "{brand} {}",
            if device.is_empty() {
                &self.address
            } else {
                &device
            }
        )
    }
}

fn amd_name(device: &str, revision: &str) -> Option<String> {
    let ids = fs::File::open("/usr/share/libdrm/amdgpu.ids").ok()?;
    for line in BufReader::new(ids).lines().map_while(Result::ok) {
        let mut fields = line.splitn(3, ',').map(str::trim);
        if fields.next()?.eq_ignore_ascii_case(device)
            && fields.next()?.eq_ignore_ascii_case(revision)
        {
            return Some(fields.next()?.to_owned());
        }
    }
    None
}

fn pci_name(vendor: &str, device: &str) -> Option<String> {
    let ids = [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ]
    .into_iter()
    .find_map(|path| fs::File::open(path).ok())?;
    let mut found = false;
    for line in BufReader::new(ids).lines().map_while(Result::ok) {
        if line.is_empty() || line.starts_with('#') || line.starts_with("\t\t") {
            continue;
        }
        let Some((id, name)) = line.trim_start().split_once(' ') else {
            continue;
        };
        if !line.starts_with('\t') {
            if found {
                break;
            }
            found = id.eq_ignore_ascii_case(vendor);
        } else if found && id.eq_ignore_ascii_case(device) {
            return Some(name.trim().to_owned());
        }
    }
    None
}

/// Missing attributes are normal. Preserve other errors without losing a card.
struct Sensors<'a>(&'a mut Vec<String>);

pub(super) struct Energy {
    time: Instant,
    channel: u8,
    microjoules: u64,
}

impl Sensors<'_> {
    fn read<T: FromStr>(&mut self, base: &Path, file: &str) -> Option<T> {
        match fs::read_to_string(base.join(file)) {
            Ok(s) => match s.trim().parse() {
                Ok(value) => return Some(value),
                Err(_) => self.0.push(format!("{file}: geçersiz değer")),
            },
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::Unsupported
                ) => {}
            Err(e) => self.0.push(format!("{file}: {e}")),
        }
        None
    }

    fn amd_clock(&mut self, base: &Path, file: &str) -> Option<f32> {
        // Only the starred DPM level is current. Never use the maximum.
        let levels: String = self.read(base, file)?;
        let active = levels.lines().find(|line| line.contains('*'))?;
        let mhz = active.split_once(':')?.1.trim().to_ascii_lowercase();
        let value = mhz.split_once("mhz")?.0.trim().parse::<u32>().ok()?;
        Some(value as f32)
    }

    fn intel_power(
        &mut self,
        root: &Path,
        now: Instant,
        energy: &mut Option<Energy>,
    ) -> Option<f32> {
        let previous = energy.take();
        // Xe can export card energy, package energy, or both. Never sum them
        // or subtract counters from different channels.
        let (channel, microjoules) = [1, 2].into_iter().find_map(|channel| {
            self.read::<u64>(root, &format!("energy{channel}_input"))
                .map(|value| (channel, value))
        })?;
        *energy = Some(Energy {
            time: now,
            channel,
            microjoules,
        });
        let old = previous.filter(|sample| sample.channel == channel)?;
        let delta = microjoules.checked_sub(old.microjoules)?;
        let dt = now.checked_duration_since(old.time)?;
        (!dt.is_zero()).then(|| (delta as f64 / 1e6 / dt.as_secs_f64()) as f32)
    }

    fn hwmon(&mut self, adapter: &Adapter) -> Option<PathBuf> {
        let path = adapter.path.join("hwmon");
        let entries = entries(&path)
            .map_err(|e| self.0.push(format!("hwmon: {e}")))
            .ok()?;
        for entry in entries {
            let root = path.join(entry);
            let name = self.read::<String>(&root, "name");
            if matches!(
                (adapter.driver, name.as_deref()),
                (GpuDriver::Amdgpu, Some("amdgpu"))
                    | (GpuDriver::I915, Some("i915"))
                    | (GpuDriver::Xe, Some("xe"))
            ) {
                return Some(root);
            }
        }
        None
    }
}

pub(super) fn sample(
    adapter: &Adapter,
    device: &mut GpuDevice,
    now: Instant,
    energy: &mut Option<Energy>,
) {
    let path = &adapter.path;
    let m = &mut device.metrics;
    let mut sensors = Sensors(&mut device.errors);
    let hwmon = sensors.hwmon(adapter);
    if let Some(root) = &hwmon {
        let temp = sensors.read::<i64>(root, "temp1_input").or_else(|| {
            // Xe reserves channel 1 for the card, 2 for the GPU package.
            if adapter.driver == GpuDriver::Xe {
                sensors.read(root, "temp2_input")
            } else {
                None
            }
        });
        m.temperature_celsius = temp.map(|t| t as f32 / 1000.0);
        m.fan_speed_rpm = sensors.read(root, "fan1_input");
        let limit = if adapter.driver == GpuDriver::Amdgpu {
            m.power_draw_watts = sensors
                .read::<u64>(root, "power1_input")
                .or_else(|| sensors.read(root, "power1_average"))
                .map(|p| p as f32 / 1_000_000.0);
            sensors.read::<u64>(root, "power1_cap")
        } else {
            m.power_draw_watts = sensors.intel_power(root, now, energy);
            // Intel PL1 is power*_max, PL2 is power*_cap.
            sensors
                .read(root, "power1_max")
                .or_else(|| sensors.read(root, "power2_max"))
        };
        m.power_limit_watts = limit.filter(|p| *p > 0).map(|p| p as f32 / 1e6);
    } else {
        *energy = None;
    }

    match adapter.driver {
        GpuDriver::Amdgpu => {
            if let Some(busy) = sensors.read::<u32>(path, "gpu_busy_percent") {
                if busy <= 100 {
                    m.activity.usage_percent = Some(busy as f32);
                } else {
                    sensors.0.push("gpu_busy_percent: geçersiz yüzde".into());
                }
            }
            m.vram_total_bytes = sensors
                .read::<u64>(path, "mem_info_vram_total")
                .filter(|v| *v > 0);
            m.vram_used_bytes = sensors.read(path, "mem_info_vram_used");
            if let (Some(used), Some(total)) = (m.vram_used_bytes, m.vram_total_bytes)
                && used > total
            {
                m.vram_used_bytes = None;
                sensors
                    .0
                    .push("mem_info_vram_used: VRAM kapasitesi aşıldı".into());
            }
            if let Some(root) = hwmon {
                m.core_clock_mhz = sensors
                    .read::<u64>(&root, "freq1_input")
                    .map(|v| v as f32 / 1e6);
                m.memory_clock_mhz = sensors
                    .read::<u64>(&root, "freq2_input")
                    .map(|v| v as f32 / 1e6);
            }
            m.core_clock_mhz = m
                .core_clock_mhz
                .or_else(|| sensors.amd_clock(path, "pp_dpm_sclk"));
            m.memory_clock_mhz = m
                .memory_clock_mhz
                .or_else(|| sensors.amd_clock(path, "pp_dpm_mclk"));
        }
        GpuDriver::I915 => {
            if let Some(card) = adapter.nodes.iter().find(|n| n.starts_with("card")) {
                let root = path.join("drm").join(card);
                m.core_clock_mhz = sensors
                    .read::<u32>(&root, "gt_act_freq_mhz")
                    .or_else(|| sensors.read(&root, "gt/gt0/rps_act_freq_mhz"))
                    .map(|mhz| mhz as f32);
            }
        }
        GpuDriver::Xe => {
            m.core_clock_mhz = sensors
                .read::<u32>(path, "tile0/gt0/freq0/act_freq")
                .map(|mhz| mhz as f32);
        }
        GpuDriver::Nvidia => {}
    }
}
