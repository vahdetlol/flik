//! Linux support depends on driver, device and permissions.
//!
//! - NVML can provide every group including separate codec loads and per-PID SM
//!   use. Older versions may only expose fan speed as a percentage.
//! - AMD uses amdgpu sysfs and hwmon. Video and process activity require DRM
//!   engine times. Unified VCN reports one video load.
//! - i915 and Xe use the busiest visible DRM engine class for overall load and
//!   share video engines. No live memory clock is inferred from frequency bounds.
//!   Intel VRAM requires local memory and a readable render node. i915 may hide
//!   usage without privileges. Thermal, fan and power readings require hwmon.

/// One round, ordered by PCI address. An empty list is a valid result.
#[derive(Debug, Default)]
pub struct Gpu {
    pub devices: Vec<GpuDevice>,
    /// Partial discovery or process scan errors, independent of individual devices.
    pub errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum GpuDriver {
    Nvidia,
    Amdgpu,
    I915,
    Xe,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuKind {
    Integrated,
    Dedicated,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuStatus {
    Active,
    Suspended,
    Transitioning,
    Unknown,
}

#[derive(Debug)]
pub struct GpuDevice {
    /// Domain:bus:slot.function, independent of card and NVML enumeration order.
    pub pci_address: String,
    pub driver: GpuDriver,
    pub name: String,
    /// Unknown until the driver identifies the memory architecture.
    pub kind: Option<GpuKind>,
    pub status: GpuStatus,
    pub metrics: GpuMetrics,
    /// Only clients visible to the sampler. None means no supported reading.
    pub processes: Option<Vec<GpuProcess>>,
    /// Failed queries on this device. Other readings remain usable.
    pub errors: Vec<String>,
}

/// None means unsupported or unavailable this round, including sleeping GPUs
/// and counters without a baseline. A measured zero is always Some(0).
#[derive(Debug, Default)]
pub struct GpuMetrics {
    pub activity: GpuActivity,
    /// True when GPU usage is estimated from visible DRM clients.
    pub usage_is_estimate: bool,
    /// Driver-reported VRAM only. On AMD APUs this can be reserved system RAM.
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub temperature_celsius: Option<f32>,
    pub core_clock_mhz: Option<f32>,
    pub memory_clock_mhz: Option<f32>,
    /// First fan. NVML reports the intended speed, hwmon reports the tachometer.
    pub fan_speed_rpm: Option<u32>,
    /// NVML's intended speed relative to the nominal maximum, possibly >100.
    pub fan_speed_percent: Option<u32>,
    /// AMD APU power can include the CPU. Intel energy deltas are interval means.
    pub power_draw_watts: Option<f32>,
    pub power_limit_watts: Option<f32>,
}

#[derive(Debug, Default)]
pub struct GpuActivity {
    pub usage_percent: Option<f32>,
    /// On DRM these are estimates from visible clients, like per-PID activity.
    pub encoder_percent: Option<f32>,
    pub decoder_percent: Option<f32>,
    /// Shared video engine on Intel and unified AMD VCN. Cannot be split.
    pub video_percent: Option<f32>,
}

#[derive(Debug)]
pub struct GpuProcess {
    pub pid: u32,
    pub activity: GpuActivity,
}
