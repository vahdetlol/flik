use super::Collector;
use crate::model::{
    Sample, SampleError,
    cpu::{Cpu, CpuTimes, LogicalCpu},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    io::{self, Read},
    time::{Duration, Instant},
};

pub(super) struct CpuCollector {
    previous: Option<Counters>,
    stat_buffer: String,
    info: CpuInfo,
    info_at: Option<Instant>,
}

impl Default for CpuCollector {
    fn default() -> Self {
        // The sampler waits one interval before publishing the first snapshot.
        let mut stat_buffer = String::new();
        Self {
            previous: Counters::read(&mut stat_buffer).ok(),
            stat_buffer,
            info: CpuInfo::default(),
            info_at: None,
        }
    }
}

impl CpuCollector {
    /// The process denominator requires all eight fields through steal.
    pub(super) fn total_ticks(&self) -> Option<u64> {
        let total = &self.previous.as_ref()?.total;
        if total.count != total.values.len() {
            return None;
        }
        total.values.iter().copied().try_fold(0_u64, u64::checked_add)
    }
}

impl Collector for CpuCollector {
    type Output = Cpu;

    fn collect(&mut self, sampled_at: Instant) -> Sample<Cpu> {
        let current = Counters::read(&mut self.stat_buffer)?;
        let result = match &self.previous {
            Some(old) => current.sample(old, sampled_at, &mut self.info, &mut self.info_at),
            None => Err(SampleError::InvalidData("İlk işlemci ölçümü bekleniyor")),
        };
        // Even a reset or an interval without ticks establishes a new baseline.
        self.previous = Some(current);
        result
    }
}

struct Counters {
    total: Ticks,
    logical: BTreeMap<u32, Ticks>,
}

impl Counters {
    fn read(stat: &mut String) -> Sample<Self> {
        stat.clear();
        fs::File::open("/proc/stat")?.read_to_string(stat)?;
        let mut total = None;
        let mut logical = BTreeMap::new();
        for line in stat.lines() {
            let mut fields = line.split_ascii_whitespace();
            let Some(suffix) = fields.next().and_then(|s| s.strip_prefix("cpu")) else {
                break;
            };
            let ticks = Ticks::parse(fields)?;
            let duplicate = if suffix.is_empty() {
                total.replace(ticks)
            } else {
                let id = suffix.parse::<u32>().map_err(|_| {
                    SampleError::InvalidData("/proc/stat işlemci kimliği geçersiz")
                })?;
                logical.insert(id, ticks)
            };
            if duplicate.is_some() {
                return Err(SampleError::InvalidData("/proc/stat işlemci satırı yinelendi"));
            }
        }
        if logical.is_empty() {
            return Err(SampleError::InvalidData("/proc/stat işlemci satırları eksik"));
        }
        Ok(Self {
            total: total.ok_or(SampleError::InvalidData("/proc/stat toplamı eksik"))?,
            logical,
        })
    }

    fn sample(
        &self,
        old: &Self,
        now: Instant,
        info: &mut CpuInfo,
        info_at: &mut Option<Instant>,
    ) -> Sample<Cpu> {
        let (usage_percent, times) = self.total.since(&old.total).ok_or(
            SampleError::InvalidData("İşlemci sayaçları ilerlemedi veya sıfırlandı"),
        )?;
        let mut errors = Vec::new();
        let mut logical_cpus = Vec::with_capacity(self.logical.len());
        let mut needs_frequency = false;
        let mut path = String::with_capacity(80);
        let mut text = String::new();
        for (&id, ticks) in &self.logical {
            // CPU IDs can have gaps. A newly online CPU has no previous interval.
            let (usage_percent, times) = old
                .logical
                .get(&id)
                .and_then(|previous| ticks.since(previous))
                .unzip();
            let frequency_mhz = frequency_mhz(id, &mut path, &mut text, &mut errors);
            needs_frequency |= frequency_mhz.is_none();
            logical_cpus.push(LogicalCpu {
                id,
                package_id: None,
                core_id: None,
                frequency_mhz,
                usage_percent,
                times,
            });
        }
        // Reuse static identity only. If any CPU needs the MHz fallback,
        // /proc/cpuinfo must be read this round, even on a cache hit.
        if needs_frequency
            || info_at.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30))
            || info.processors.keys().ne(self.logical.keys())
        {
            *info = read_optional("/proc/cpuinfo", &mut errors)
                .map(|text| CpuInfo::parse(&text))
                .unwrap_or_default();
            *info_at = info.model_name.as_ref().map(|_| now);
        }
        for cpu in &mut logical_cpus {
            let id = cpu.id;
            let details = info.processors.get(&id).copied().unwrap_or_default();
            let mut topology = |field: &str| {
                let path = format!("/sys/devices/system/cpu/cpu{id}/topology/{field}");
                read_optional(&path, &mut errors)?.trim().parse::<u32>().ok()
            };
            cpu.package_id = details.package_id.or_else(|| topology("physical_package_id"));
            cpu.core_id = details.core_id.or_else(|| topology("core_id"));
            cpu.frequency_mhz = cpu.frequency_mhz.or(details.frequency_mhz);
        }
        let cores: Option<BTreeSet<_>> = logical_cpus
            .iter()
            .map(|cpu| Some((cpu.package_id?, cpu.core_id?)))
            .collect();
        Ok(Cpu {
            usage_percent,
            times,
            model_name: info.model_name.clone(),
            physical_core_count: cores.map(|ids| ids.len()),
            logical_cpus,
            load_average: load_average(&mut errors),
            errors,
        })
    }
}

// /proc/stat order through steal. Adding guest or guest_nice would count them twice.
struct Ticks {
    values: [u64; 8],
    count: usize,
}

impl Ticks {
    fn parse<'a>(fields: impl Iterator<Item = &'a str>) -> Sample<Self> {
        let mut values = [0; 8];
        let mut count = 0;
        for (slot, field) in values.iter_mut().zip(fields) {
            *slot = field.parse().map_err(|_| {
                SampleError::InvalidData("/proc/stat işlemci sayacı geçersiz")
            })?;
            count += 1;
        }
        if count < 4 {
            return Err(SampleError::InvalidData("/proc/stat işlemci sayaçları eksik"));
        }
        Ok(Self { values, count })
    }

    fn since(&self, old: &Self) -> Option<(f32, CpuTimes)> {
        if self.count != old.count {
            return None;
        }
        let mut delta = [0_u64; 8];
        for (i, value) in delta.iter_mut().enumerate().take(self.count) {
            *value = self.values[i].checked_sub(old.values[i])?;
        }
        // Subtract before summing so even near u64::MAX the interval is exact.
        let total: u128 = delta.iter().copied().map(u128::from).sum();
        if total == 0 {
            return None;
        }
        let percent = |ticks: u128| (100.0 * ticks as f64 / total as f64) as f32;
        let optional = |i: usize| (i < self.count).then(|| percent(delta[i].into()));
        let busy = total - u128::from(delta[3]) - u128::from(delta[4]);
        let times = CpuTimes {
            user_percent: percent(delta[0].into()),
            nice_percent: percent(delta[1].into()),
            system_percent: percent(delta[2].into()),
            idle_percent: percent(delta[3].into()),
            iowait_percent: optional(4),
            irq_percent: optional(5),
            softirq_percent: optional(6),
            steal_percent: optional(7),
        };
        Some((percent(busy), times))
    }
}

#[derive(Default)]
struct CpuInfo {
    model_name: Option<String>,
    processors: BTreeMap<u32, ProcessorInfo>,
}

#[derive(Clone, Copy, Default)]
struct ProcessorInfo {
    package_id: Option<u32>,
    core_id: Option<u32>,
    frequency_mhz: Option<f64>,
}

impl CpuInfo {
    fn parse(text: &str) -> Self {
        let mut info = Self::default();
        let mut fallback = None;
        for block in text.split("\n\n") {
            let mut id = None;
            let mut processor = ProcessorInfo::default();
            for line in block.lines() {
                let Some((key, value)) = line.split_once(':') else {
                    continue;
                };
                let value = value.trim();
                if value.is_empty() {
                    continue;
                }
                match key.trim() {
                    "processor" => id = value.parse().ok(),
                    "physical id" => processor.package_id = value.parse().ok(),
                    "core id" => processor.core_id = value.parse().ok(),
                    "model name" if info.model_name.is_none() => {
                        info.model_name = Some(value.to_owned());
                    }
                    "Processor" | "Hardware" | "cpu model" if fallback.is_none() => {
                        fallback = Some(value.to_owned());
                    }
                    key if key.eq_ignore_ascii_case("cpu MHz") => {
                        processor.frequency_mhz = value
                            .parse::<f64>()
                            .ok()
                            .filter(|mhz| mhz.is_finite() && *mhz > 0.0);
                    }
                    _ => {}
                }
            }
            if let Some(id) = id {
                info.processors.insert(id, processor);
            }
        }
        info.model_name = info.model_name.or(fallback);
        info
    }
}

type Errors = Vec<(String, SampleError)>;

fn read_optional(path: &str, errors: &mut Errors) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => {
            errors.push((path.to_owned(), e.into()));
            None
        }
    }
}

fn frequency_mhz(
    id: u32,
    path: &mut String,
    text: &mut String,
    errors: &mut Errors,
) -> Option<f64> {
    // The per-CPU symlink also resolves policies shared by several CPUs.
    for (prefix, suffix) in [
        ("cpu", "cpufreq/scaling_cur_freq"),
        ("cpu", "cpufreq/cpuinfo_cur_freq"),
        ("cpufreq/policy", "scaling_cur_freq"),
    ] {
        path.clear();
        let _ = write!(path, "/sys/devices/system/cpu/{prefix}{id}/{suffix}");
        text.clear();
        match fs::File::open(path.as_str()).and_then(|mut f| f.read_to_string(text)) {
            Ok(_) => match text.trim().parse::<u64>() {
                Ok(0) => continue,
                Ok(khz) => return Some(khz as f64 / 1000.0),
                Err(_) => errors.push((
                    path.clone(),
                    SampleError::InvalidData("İşlemci frekansı geçersiz"),
                )),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => errors.push((path.clone(), e.into())),
        }
    }
    None
}

fn load_average(errors: &mut Errors) -> Option<[f64; 3]> {
    let path = "/proc/loadavg";
    let text = read_optional(path, errors)?;
    let mut fields = text.split_ascii_whitespace();
    let mut load = [0.0; 3];
    for value in &mut load {
        let parsed = fields.next().and_then(|s| s.parse::<f64>().ok());
        let Some(number) = parsed.filter(|n| n.is_finite() && *n >= 0.0) else {
            errors.push((path.into(), SampleError::InvalidData("Yük ortalaması geçersiz")));
            return None;
        };
        *value = number;
    }
    Some(load)
}
