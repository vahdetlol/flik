use super::SampleError;

#[derive(Default)]
pub struct Sensors {
    pub cpu_temperatures: Vec<CpuTemperature>,
    pub fans: Vec<Fan>,
    /// Separate channels may cover overlapping hardware. Do not sum them.
    pub power: Vec<Power>,
    /// Failed paths in an otherwise usable sample.
    pub errors: Vec<(String, SampleError)>,
}

impl Sensors {
    /// Hottest package or die, then a CPU sensor, cooling control or SoC.
    /// Keep the source visible so a Tctl fallback can be identified.
    pub fn cpu_temperature(&self) -> Option<&CpuTemperature> {
        use CpuTemperatureKind::*;
        self.cpu_temperatures
            .iter()
            .filter_map(|temp| {
                let priority = match temp.kind {
                    Package | Die => 4,
                    Cpu => 3,
                    Control => 2,
                    Soc => 1,
                    Core(_) | Ccd(_) => return None,
                };
                Some((priority, temp))
            })
            .max_by(|(a, left), (b, right)| {
                a.cmp(b)
                    .then_with(|| left.celsius.total_cmp(&right.celsius))
            })
            .map(|(_, temp)| temp)
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SensorSource {
    pub path: String,
    pub driver: String,
    pub label: Option<String>,
}

pub struct CpuTemperature {
    pub source: SensorSource,
    pub package_id: Option<u32>,
    pub kind: CpuTemperatureKind,
    pub celsius: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CpuTemperatureKind {
    Package,
    Die,
    /// AMD Tctl can include an offset used for fan control.
    Control,
    /// Physical core ID within the package, independent of logical CPU IDs.
    Core(u32),
    /// A chiplet can contain multiple cores.
    Ccd(u32),
    Cpu,
    Soc,
}

pub struct Fan {
    pub source: SensorSource,
    pub rpm: u32,
}

pub struct Power {
    pub source: SensorSource,
    pub watts: f64,
    pub energy_wh: f64,
    pub kind: PowerKind,
}

pub enum PowerKind {
    Instantaneous,
    DriverAverage,
    IntervalAverage,
}
