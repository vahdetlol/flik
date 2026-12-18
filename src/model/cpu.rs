use super::SampleError;

pub struct Cpu {
    /// Global usage across all logical CPUs, in the range 0..=100.
    /// The first snapshot establishes the baseline for both interval values.
    pub usage_percent: Option<f32>,
    pub times: Option<CpuTimes>,
    pub model_name: Option<String>,
    /// Physical cores represented by the online CPUs, counting SMT siblings once.
    pub physical_core_count: Option<usize>,
    /// One entry per online logical CPU, sorted by Linux CPU ID.
    pub logical_cpus: Vec<LogicalCpu>,
    /// System load over 1, 5 and 15 minutes.
    pub load_average: Option<[f64; 3]>,
    /// Optional sources that failed without invalidating the usage sample.
    pub errors: Vec<(String, SampleError)>,
}

impl Cpu {
    pub fn logical_core_count(&self) -> usize {
        self.logical_cpus.len()
    }
}

pub struct LogicalCpu {
    pub id: u32,
    pub package_id: Option<u32>,
    pub core_id: Option<u32>,
    pub frequency_mhz: Option<f64>,
    /// Both interval measurements are absent until two readings are comparable.
    pub usage_percent: Option<f32>,
    pub times: Option<CpuTimes>,
}

/// Shares of elapsed ticks. Linux includes guest time in user and nice.
pub struct CpuTimes {
    pub user_percent: f32,
    pub nice_percent: f32,
    pub system_percent: f32,
    pub idle_percent: f32,
    pub iowait_percent: Option<f32>,
    pub irq_percent: Option<f32>,
    pub softirq_percent: Option<f32>,
    pub steal_percent: Option<f32>,
}
