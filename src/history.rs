use crate::{
    config::Config,
    model::{Snapshot, cpu::LogicalCpu},
};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

/// Only plot values and stable lookup keys survive the latest snapshot.
pub struct Point {
    pub sampled_at: Instant,
    pub cpu_percent: Option<f32>,
    pub memory_percent: Option<f32>,
    cores: Cores,
    gpus: Box<[(Arc<str>, f32)]>,
    network: Box<[(u32, [Option<f32>; 2])]>,
}

enum Cores {
    Dense(Box<[f32]>),
    Sparse(Box<[(u32, f32)]>),
}

impl Cores {
    fn record(cpus: &[LogicalCpu]) -> Self {
        // The index is the CPU ID only for a complete zero-based sequence.
        if cpus
            .iter()
            .enumerate()
            .all(|(i, c)| c.id as usize == i && c.usage_percent.is_some())
        {
            Self::Dense(cpus.iter().map(|c| c.usage_percent.unwrap()).collect())
        } else {
            Self::Sparse(
                cpus.iter()
                    .filter_map(|c| Some((c.id, c.usage_percent?)))
                    .collect(),
            )
        }
    }
}

impl Point {
    pub fn peak_gpu(&self) -> Option<f32> {
        self.gpus.iter().map(|g| g.1).reduce(f32::max)
    }
    pub fn total_rates(&self) -> [Option<f32>; 2] {
        [0, 1].map(|i| {
            self.network
                .iter()
                .filter_map(|(_, rates)| rates[i])
                .reduce(|a, b| a + b)
        })
    }

    pub fn core(&self, id: u32) -> Option<f32> {
        match &self.cores {
            Cores::Dense(values) => values.get(id as usize).copied(),
            Cores::Sparse(values) => {
                let i = values.binary_search_by_key(&id, |c| c.0).ok()?;
                Some(values[i].1)
            }
        }
    }

    pub fn gpu(&self, address: &str) -> Option<f32> {
        self.gpus
            .iter()
            .find(|g| g.0.as_ref() == address)
            .map(|g| g.1)
    }

    pub fn traffic(&self, index: u32) -> [Option<f32>; 2] {
        // Network interfaces are published in ascending ifindex order.
        self.network
            .binary_search_by_key(&index, |n| n.0)
            .map_or([None; 2], |i| self.network[i].1)
    }
}

/// Only the sampler needs the full timestamp ring. It enforces both limits
/// even when the history window shrinks and grows again during a pause.
#[derive(Default)]
pub struct Timeline {
    times: VecDeque<Instant>,
    gpu_addresses: Vec<Arc<str>>,
}

/// Keep the newest point inline. The queue only allocates if the UI falls behind.
pub struct Batch {
    newest: Point,
    unread: VecDeque<Point>,
    total: usize,
    config: Config,
}

impl Timeline {
    pub fn record(&mut self, snapshot: &Snapshot, config: Config) -> Batch {
        let now = snapshot.sampled_at;
        while self.times.len() >= config.history_capacity
            || self
                .times
                .front()
                .is_some_and(|t| now.duration_since(*t) > config.history_duration)
        {
            self.times.pop_front();
        }
        self.times.push_back(now);
        trim_capacity(&mut self.times, config.history_capacity);

        let cpu = snapshot.cpu.as_ref().ok();
        let devices = snapshot
            .gpu
            .as_ref()
            .map(|g| g.devices.as_slice())
            .unwrap_or_default();
        if self
            .gpu_addresses
            .iter()
            .map(|s| s.as_ref())
            .ne(devices.iter().map(|d| d.pci_address.as_str()))
        {
            self.gpu_addresses = devices
                .iter()
                .map(|d| Arc::from(d.pci_address.as_str()))
                .collect();
        }
        let gpus = devices
            .iter()
            .zip(&self.gpu_addresses)
            .filter_map(|(d, address)| {
                let usage = d.metrics.activity.usage_percent?;
                Some((Arc::clone(address), usage))
            })
            .collect();
        let network = snapshot
            .network
            .iter()
            .flat_map(|n| &n.interfaces)
            .filter_map(|nic| {
                let t = nic.traffic.as_ref().ok()?;
                Some((
                    nic.index,
                    [
                        t.download_bytes_per_second.map(|v| v as f32),
                        t.upload_bytes_per_second.map(|v| v as f32),
                    ],
                ))
            })
            .collect();
        Batch {
            newest: Point {
                sampled_at: now,
                cpu_percent: cpu.and_then(|cpu| cpu.usage_percent),
                memory_percent: snapshot.memory.as_ref().ok().map(|ram| ram.usage_percent()),
                cores: Cores::record(cpu.map(|c| c.logical_cpus.as_slice()).unwrap_or_default()),
                gpus,
                network,
            },
            unread: VecDeque::new(),
            total: self.times.len(),
            config,
        }
    }
}

fn trim_capacity<T>(ring: &mut VecDeque<T>, capacity: usize) {
    if ring.capacity() > capacity.saturating_mul(2) {
        ring.shrink_to(capacity);
    }
}

impl Batch {
    /// Carry forward only the still-live suffix of an unconsumed publication.
    pub fn include_unread(&mut self, mut older: Self) {
        if self.total > 1 {
            while older.unread.len() > self.total - 2 {
                older.unread.pop_front();
            }
            older.unread.push_back(older.newest);
            self.unread = older.unread;
            trim_capacity(&mut self.unread, self.config.history_capacity);
        }
    }

    /// The displayed prefix and unread suffix are disjoint and chronological.
    pub fn into_history(mut self, displayed: Option<History>) -> History {
        let keep = self.total - 1 - self.unread.len();
        let mut points = if let Some(History { mut points, .. }) = displayed
            && keep > 0
        {
            debug_assert!(points.len() >= keep);
            points.drain(..points.len().saturating_sub(keep));
            points.append(&mut self.unread);
            points
        } else {
            self.unread
        };
        points.push_back(self.newest);
        trim_capacity(&mut points, self.config.history_capacity);
        History {
            points,
            window: self.config.history_duration,
        }
    }
}

pub struct History {
    window: Duration,
    points: VecDeque<Point>,
}

impl History {
    /// Binary search on the ring without copying or making it contiguous.
    pub fn nearest(&self, age_seconds: f32) -> Option<&Point> {
        let newest = self.points.back()?.sampled_at;
        let age = |p: &Point| newest.duration_since(p.sampled_at).as_secs_f32();
        let i = self.points.partition_point(|p| age(p) > age_seconds);
        let next = self.points.get(i)?;
        if i > 0 {
            let previous = &self.points[i - 1];
            if age(previous) - age_seconds < age_seconds - age(next) {
                return Some(previous);
            }
        }
        Some(next)
    }

    pub fn window(&self) -> Duration {
        self.window
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &Point> + ExactSizeIterator {
        self.points.iter()
    }
}
