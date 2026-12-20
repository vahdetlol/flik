use super::Collector;
use crate::model::{
    Sample, SampleError,
    sensors::{CpuTemperature, CpuTemperatureKind, Fan, Power, PowerKind, SensorSource, Sensors},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::Path,
    str::FromStr,
    time::Instant,
};

#[derive(Default)]
pub(super) struct SensorsCollector {
    previous: BTreeMap<SensorSource, Energy>,
    consumption: BTreeMap<SensorSource, (Instant, f64, f64)>,
}

impl Collector for SensorsCollector {
    type Output = Sensors;

    fn collect(&mut self, sampled_at: Instant) -> Sample<Sensors> {
        let mut scan = Scan::default();
        let hwmon = Path::new("/sys/class/hwmon");
        for entry in scan.entries(hwmon) {
            if numbered(&entry, "hwmon").is_some() {
                scan.hwmon(&hwmon.join(entry), sampled_at);
            }
        }
        if scan.readings.cpu_temperature().is_none_or(|temp| {
            matches!(temp.kind, CpuTemperatureKind::Control | CpuTemperatureKind::Soc)
        }) {
            scan.thermal();
        }
        scan.powercap(sampled_at);

        for (source, energy) in &scan.energy {
            if let Some(old) = self.previous.get(source)
                && let Some(watts) = energy.watts_since(old)
            {
                scan.readings.power.push(Power {
                    source: source.clone(),
                    watts,
                    energy_wh: 0.0,
                    kind: PowerKind::IntervalAverage,
                });
            }
        }
        // Channels can overlap. Integrate each independently, and never
        // extrapolate an instantaneous reading across a gap in sampling.
        for power in &mut scan.readings.power {
            if let Some(&(at, watts, accumulated)) = self.consumption.get(&power.source) {
                let seconds = sampled_at.saturating_duration_since(at).as_secs_f64();
                let mean = match power.kind {
                    PowerKind::IntervalAverage => power.watts,
                    _ if seconds > 30.0 => 0.0,
                    _ => (watts + power.watts) * 0.5,
                };
                power.energy_wh = accumulated + mean * seconds / 3600.0;
            } else if let Some(old) = self.previous.get(&power.source) {
                let seconds = sampled_at.saturating_duration_since(old.sampled_at).as_secs_f64();
                power.energy_wh = power.watts * seconds / 3600.0;
            }
            self.consumption.insert(
                power.source.clone(),
                (sampled_at, power.watts, power.energy_wh),
            );
        }
        self.consumption.retain(|_,(at,_,_)| *at == sampled_at);
        // Drop baselines for disconnected or unreadable devices.
        self.previous = scan.energy;
        let mut readings = scan.readings;
        if readings.cpu_temperatures.is_empty()
            && readings.fans.is_empty()
            && readings.power.is_empty()
            && self.previous.is_empty()
            && let Some((_, error)) = readings.errors.pop()
        {
            return Err(error);
        }
        Ok(readings)
    }
}

struct Energy {
    sampled_at: Instant,
    microjoules: u64,
    range_uj: Option<u64>,
}

impl Energy {
    fn watts_since(&self, old: &Self) -> Option<f64> {
        let elapsed = self.sampled_at.checked_duration_since(old.sampled_at)?;
        if elapsed.is_zero() || self.range_uj != old.range_uj {
            return None;
        }
        let delta = self.microjoules.checked_sub(old.microjoules).or_else(|| {
            // Only accept a short wrap across a known RAPL boundary. Otherwise
            // treat a decrease as a reset and wait for the next interval.
            let range = self.range_uj?;
            let wrapped = range
                .checked_sub(old.microjoules)?
                .checked_add(self.microjoules)?;
            (wrapped < range / 2).then_some(wrapped)
        })?;
        Some(delta as f64 / 1_000_000.0 / elapsed.as_secs_f64())
    }
}

#[derive(Default)]
struct Scan {
    readings: Sensors,
    energy: BTreeMap<SensorSource, Energy>,
    buffer: String,
}

#[cfg(target_os = "linux")]
fn can_poll_hwmon(dir: &Path, name: Option<&str>) -> bool {
    use crate::model::gpu::GpuStatus;

    let is_gpu = |name: &str| {
        matches!(
            name.split('_').next(),
            Some("amdgpu" | "i915" | "xe" | "nvidia" | "nouveau" | "radeon")
        )
    };
    let device = dir.join("device");
    if !name.is_some_and(is_gpu)
        && !fs::read_link(device.join("driver"))
            .ok()
            .and_then(|path| path.file_name()?.to_str().map(is_gpu))
            .unwrap_or(false)
    {
        return true;
    }
    matches!(super::gpu::power_status(&device), Ok(GpuStatus::Active))
}

impl Scan {
    fn hwmon(&mut self, root: &Path, sampled_at: Instant) {
        // hwmon indices may be reused. Include the backing device in the
        // channel path so its energy counter cannot inherit another device's ticks.
        let mut dir = match fs::canonicalize(root) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => {
                self.error(root, error.into());
                return;
            }
        };
        let mut driver = self.text(&dir.join("name"));
        // hwmon may expose a different name from the bound PCI driver.
        // Never read a GPU channel unless the same PM check as DRM succeeds.
        #[cfg(target_os = "linux")]
        if !can_poll_hwmon(&dir, driver.as_deref()) {
            return;
        }
        let mut files = self.entries(&dir);
        // Older drivers expose the channels on the parent device.
        if files.contains("device") && !files.iter().any(|name| channel(name).is_some()) {
            dir.push("device");
            files = self.entries(&dir);
            driver = driver.or_else(|| self.text(&dir.join("name")));
        }
        let driver = driver.unwrap_or_default();
        let mut package_id = None;
        let first_temp = self.readings.cpu_temperatures.len();
        // powerN_input and powerN_average belong to a single channel.
        let channels: BTreeSet<_> = files.iter().filter_map(|file| channel(file)).collect();
        for stem in channels {
            let fault = format!("{stem}_fault");
            if files.contains(&fault) && self.number::<u32>(&dir.join(fault)) != Some(0) {
                continue;
            }
            let enable = format!("{stem}_enable");
            if files.contains(&enable) && self.number::<u32>(&dir.join(enable)) != Some(1) {
                continue;
            }
            let label_file = format!("{stem}_label");
            let label = if files.contains(&label_file) {
                self.text(&dir.join(label_file))
            } else {
                None
            };
            let input = format!("{stem}_input");
            let source = |path: &Path, label| SensorSource {
                path: path.display().to_string(),
                driver: driver.clone(),
                label,
            };
            if stem.starts_with("temp") {
                let lower = label.as_deref().unwrap_or_default().to_ascii_lowercase();
                let Some(kind) = temperature_kind(&driver, &lower, stem) else {
                    continue;
                };
                if let Some(id) = numbered(&lower, "package id ") {
                    package_id = Some(id);
                }
                let path = dir.join(input);
                if let Some(celsius) = self.temperature(&path) {
                    self.readings.cpu_temperatures.push(CpuTemperature {
                        source: source(&path, label),
                        package_id: None,
                        kind,
                        celsius,
                    });
                }
            } else if stem.starts_with("fan") {
                let path = dir.join(input);
                if let Some(rpm) = self.number(&path) {
                    self.readings.fans.push(Fan { source: source(&path, label), rpm });
                }
            } else if stem.starts_with("power") {
                let average = format!("{stem}_average");
                for (file, kind) in [
                    (input, PowerKind::Instantaneous),
                    (average, PowerKind::DriverAverage),
                ] {
                    if !files.contains(&file) {
                        continue;
                    }
                    let path = dir.join(file);
                    if let Some(value) = self.number::<u64>(&path) {
                        self.readings.power.push(Power {
                            source: source(&path, label),
                            energy_wh: 0.0,
                            watts: value as f64 / 1_000_000.0,
                            kind,
                        });
                        break;
                    }
                }
            } else {
                let path = dir.join(input);
                let Some(microjoules) = self.number(&path) else { continue };
                self.energy.insert(
                    source(&path, label),
                    Energy {
                        sampled_at,
                        microjoules,
                        range_uj: None,
                    },
                );
            }
        }
        // Package and core files can appear in any order, including sparse IDs.
        for temp in &mut self.readings.cpu_temperatures[first_temp..] {
            temp.package_id = package_id;
        }
    }

    fn thermal(&mut self) {
        let thermal = Path::new("/sys/class/thermal");
        for entry in self.entries(thermal) {
            if numbered(&entry, "thermal_zone").is_none() {
                continue;
            }
            let dir = thermal.join(entry);
            let Some(label) = self.text(&dir.join("type")) else {
                continue;
            };
            let Some(kind) = cpu_zone(&label.to_ascii_lowercase()) else {
                continue;
            };
            let path = dir.join("temp");
            if let Some(celsius) = self.temperature(&path) {
                self.readings.cpu_temperatures.push(CpuTemperature {
                    source: SensorSource {
                        path: path.display().to_string(),
                        driver: "thermal".into(),
                        label: Some(label),
                    },
                    package_id: None,
                    kind,
                    celsius,
                });
            }
        }
    }

    fn powercap(&mut self, sampled_at: Instant) {
        let root = Path::new("/sys/class/powercap");
        for entry in self.entries(root) {
            let Some((driver, index)) = entry.split_once(':') else {
                continue;
            };
            // Subzones such as intel-rapl:0:0 overlap the package.
            if !driver.contains("rapl") || index.parse::<u32>().is_err() {
                continue;
            }
            let dir = root.join(&entry);
            let label = self.text(&dir.join("name"));
            let path = dir.join("energy_uj");
            if let Some(microjoules) = self.number(&path) {
                let range_uj = self.number(&dir.join("max_energy_range_uj"));
                let source = SensorSource {
                    path: path.display().to_string(),
                    driver: driver.into(),
                    label,
                };
                self.energy.insert(
                    source,
                    Energy {
                        sampled_at,
                        microjoules,
                        range_uj,
                    },
                );
            }
        }
    }

    fn temperature(&mut self, path: &Path) -> Option<f32> {
        let millidegrees = self.number::<i32>(path)?;
        if millidegrees <= -273_150 {
            self.error(path, SampleError::InvalidData("Sıcaklık geçersiz"));
            return None;
        }
        Some(millidegrees as f32 / 1000.0)
    }

    fn entries(&mut self, dir: &Path) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        match fs::read_dir(dir) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => {
                            let name = entry.file_name().into_string().unwrap_or_else(|name| {
                                name.to_string_lossy().into_owned()
                            });
                            names.insert(name);
                        }
                        Err(error) => self.error(dir, error.into()),
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => self.error(dir, error.into()),
        }
        names
    }

    fn text(&mut self, path: &Path) -> Option<String> {
        self.read(path).map(str::to_owned)
    }

    fn read(&mut self, path: &Path) -> Option<&str> {
        self.buffer.clear();
        match fs::File::open(path).and_then(|mut file| file.read_to_string(&mut self.buffer)) {
            Ok(_) => Some(self.buffer.trim()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                self.error(path, error.into());
                None
            }
        }
    }

    fn number<T: FromStr>(&mut self, path: &Path) -> Option<T> {
        self.read(path)?
            .parse()
            .map_err(|_| self.error(path, SampleError::InvalidData("Sensör değeri geçersiz")))
            .ok()
    }

    fn error(&mut self, path: &Path, error: SampleError) {
        self.readings.errors.push((path.display().to_string(), error));
    }
}

fn numbered(name: &str, prefix: &str) -> Option<u32> {
    name.strip_prefix(prefix)?.parse().ok()
}

fn channel(file: &str) -> Option<&str> {
    let (stem, attr) = file.split_once('_')?;
    let valid = match attr {
        "input" => ["temp", "fan", "power", "energy"]
            .iter()
            .any(|p| numbered(stem, p).is_some()),
        "average" => numbered(stem, "power").is_some(),
        _ => false,
    };
    valid.then_some(stem)
}

fn temperature_kind(driver: &str, label: &str, stem: &str) -> Option<CpuTemperatureKind> {
    use CpuTemperatureKind::*;
    if numbered(label, "package id ").is_some() {
        return Some(Package);
    }
    if let Some(id) = numbered(label, "core ") {
        return Some(Core(id));
    }
    if let Some(id) = numbered(label, "tccd") {
        return Some(Ccd(id));
    }
    match label {
        "tdie" => Some(Die),
        "tctl" => Some(Control),
        "soc temperature" => Some(Soc),
        "" if driver == "coretemp" => match numbered(stem, "temp")? {
            1 => Some(Package),
            n => n.checked_sub(2).map(Core),
        },
        "" if matches!(driver, "k10temp" | "k8temp" | "zenpower") && stem == "temp1" => {
            Some(Control)
        }
        "" => cpu_zone(&driver.to_ascii_lowercase()),
        _ => cpu_zone(label),
    }
}

fn cpu_zone(name: &str) -> Option<CpuTemperatureKind> {
    use CpuTemperatureKind::*;
    match name {
        "x86_pkg_temp" | "x86_pkg_temp_thermal" | "cpu package" => Some(Package),
        "soc" | "soc-thermal" | "soc_thermal" => Some(Soc),
        "cpu" | "cpu temp" | "cpu temperature" | "cputin" => Some(Cpu),
        _ if name.starts_with("cpu") && (name.contains("thermal") || name.contains("temp")) => {
            Some(Cpu)
        }
        _ => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::can_poll_hwmon;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn gpu_hwmon_requires_confirmed_active_device() {
        let dir = std::env::temp_dir().join(format!("flik-hwmon-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let device = dir.join("device");
        fs::create_dir_all(device.join("power")).unwrap();
        assert!(can_poll_hwmon(&dir, Some("k10temp")));
        assert!(!can_poll_hwmon(&dir, Some("xe_gt0")));

        symlink("/sys/bus/pci/drivers/amdgpu", device.join("driver")).unwrap();
        let status = device.join("power/runtime_status");
        let state = device.join("power_state");
        fs::write(&state, "D0").unwrap();
        for value in ["suspended", "suspending", "resuming", "error"] {
            fs::write(&status, value).unwrap();
            assert!(!can_poll_hwmon(&dir, Some("amdgpu")));
            assert!(!can_poll_hwmon(&dir, Some("alias")));
        }
        fs::write(&status, "active").unwrap();
        assert!(can_poll_hwmon(&dir, Some("amdgpu")));
        fs::write(&status, "unsupported").unwrap();
        assert!(can_poll_hwmon(&dir, Some("amdgpu")));
        fs::write(&state, "D3cold").unwrap();
        assert!(!can_poll_hwmon(&dir, Some("amdgpu")));
        fs::remove_dir_all(dir).unwrap();
    }
}
