//! Optional NVML C ABI, based on NVIDIA's nvml.h. No SDK, CUDA runtime or
//! link-time NVIDIA dependency. Only this module sees the library or handles.

use crate::model::gpu::{GpuActivity, GpuDevice, GpuKind, GpuProcess};
use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char, c_int, c_uint, c_void},
    ptr,
};

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlclose(library: *mut c_void) -> c_int;
}

struct Library(*mut c_void);

impl Library {
    fn open() -> Result<Self, String> {
        for name in [c"libnvidia-ml.so.1", c"libnvidia-ml.so"] {
            // SAFETY: fixed NUL-terminated SONAME, RTLD_NOW with local scope.
            let handle = unsafe { dlopen(name.as_ptr(), 2) };
            if !handle.is_null() {
                return Ok(Self(handle));
            }
        }
        Err("NVML yüklenemedi (libnvidia-ml.so.1)".into())
    }

    fn symbol(&self, name: &CStr) -> *mut c_void {
        // SAFETY: self owns a live library and name is NUL-terminated.
        unsafe { dlsym(self.0, name.as_ptr()) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: the sole owner closes the successful dlopen exactly once.
        unsafe { dlclose(self.0) };
    }
}

// POSIX dlsym returns a data pointer even for functions. Keep each symbol's
// exact nvml.h function type next to its name. No pointer may outlive Library.
macro_rules! symbol {
    ($lib:expr, $name:expr, $ty:ty) => {{
        let address = $lib.symbol($name);
        if address.is_null() {
            None
        } else {
            // SAFETY: all uses below pair a fixed NVML symbol with its C ABI.
            Some(unsafe { std::mem::transmute::<*mut c_void, $ty>(address) })
        }
    }};
}

type Handle = *mut c_void;
type Status = c_int;
type Lifecycle = unsafe extern "C" fn() -> Status;
type ByPci = unsafe extern "C" fn(*const c_char, *mut Handle) -> Status;
type Name = unsafe extern "C" fn(Handle, *mut c_char, c_uint) -> Status;
type Get<T> = unsafe extern "C" fn(Handle, *mut T) -> Status;
type GetKind = unsafe extern "C" fn(Handle, c_uint, *mut c_uint) -> Status;
type Media = unsafe extern "C" fn(Handle, *mut c_uint, *mut c_uint) -> Status;
type Processes = unsafe extern "C" fn(Handle, *mut ProcessSample, *mut c_uint, u64) -> Status;

const SUCCESS: Status = 0;
const NOT_SUPPORTED: Status = 3;
const NOT_FOUND: Status = 6;
const INSUFFICIENT_SIZE: Status = 7;
const FUNCTION_NOT_FOUND: Status = 13;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
#[derive(Default)]
struct MemoryV2 {
    version: u32,
    total: u64,
    reserved: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
struct Temperature {
    version: u32,
    sensor: u32,
    celsius: i32,
}

#[repr(C)]
struct FanSpeed {
    version: u32,
    fan: u32,
    rpm: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessSample {
    pid: u32,
    timestamp_us: u64,
    sm: u32,
    memory: u32,
    encoder: u32,
    decoder: u32,
}

// Per-device counters are independent of the shared NVML session.
#[derive(Default)]
pub(super) struct ProcessSamples {
    cursor: Option<u64>,
    buffer: Vec<ProcessSample>,
}

pub(super) struct Session {
    lib: Library,
    shutdown: Lifecycle,
    by_pci: ByPci,
}

impl Session {
    pub fn open() -> Result<Self, String> {
        let lib = Library::open()?;
        // Only lazy init and direct PCI lookup. Legacy init or enumeration by
        // index could attach to other cards, including a suspended dGPU.
        let init = symbol!(lib, c"nvmlInit_v2", Lifecycle).ok_or("nvmlInit_v2 bulunamadı")?;
        let shutdown = symbol!(lib, c"nvmlShutdown", Lifecycle).ok_or("nvmlShutdown bulunamadı")?;
        let by_pci = symbol!(lib, c"nvmlDeviceGetHandleByPciBusId_v2", ByPci)
            .ok_or("NVML PCI sorgusu bulunamadı")?;
        // SAFETY: the library stays loaded through the matching shutdown.
        let status = unsafe { init() };
        if status != SUCCESS {
            return Err(format!("nvmlInit_v2: {status}"));
        }
        Ok(Self {
            lib,
            shutdown,
            by_pci,
        })
    }

    /// A failed PCI lookup requires a fresh session on the next round.
    pub fn sample(&self, device: &mut GpuDevice, samples: &mut ProcessSamples) -> bool {
        let Ok(address) = CString::new(device.pci_address.as_str()) else {
            return false;
        };
        let mut handle = ptr::null_mut();
        // SAFETY: live session, NUL-terminated PCI address and writable handle.
        let status = unsafe { (self.by_pci)(address.as_ptr(), &mut handle) };
        if status != SUCCESS || handle.is_null() {
            device.errors.push(format!("NVML PCI: {status}"));
            samples.cursor = None;
            return false;
        }
        let errors = &mut device.errors;
        let m = &mut device.metrics;
        let lib = &self.lib;
        if let Some(name) = symbol!(lib, c"nvmlDeviceGetName", Name) {
            let mut buffer = [0u8; 96];
            // SAFETY: handle belongs to this session and the size is in bytes.
            let status = unsafe { name(handle, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
            if success(status, c"nvmlDeviceGetName", errors)
                && let Ok(text) = CStr::from_bytes_until_nul(&buffer)
                && !text.is_empty()
                && device.name.as_bytes() != text.to_bytes()
            {
                device.name = text.to_string_lossy().into_owned();
            }
        }

        // These functions write one typed output, optionally taking a domain.
        // Missing symbols are per-metric.
        macro_rules! get {
            ($name:expr, $ty:ty, $initial:expr $(, $arg:expr)*) => {
                symbol!(lib, $name, $ty).and_then(|function| {
                    let mut value = $initial;
                    // SAFETY: the opaque handle and output live through the
                    // synchronous call, whose signature checks all arguments.
                    let status = unsafe { function(handle, $($arg,)* &mut value) };
                    success(status, $name, errors).then_some(value)
                })
            };
        }
        m.activity.usage_percent = get!(
            c"nvmlDeviceGetUtilizationRates",
            Get<Utilization>,
            Utilization::default()
        )
        .and_then(|v| percent(v.gpu));
        // Match nvidia-smi's allocated VRAM. Only the legacy API includes
        // memory reserved for the driver and firmware in the used count.
        let memory = MemoryV2 {
            version: size_of::<MemoryV2>() as u32 | (2 << 24),
            ..MemoryV2::default()
        };
        let vram = get!(c"nvmlDeviceGetMemoryInfo_v2", Get<MemoryV2>, memory)
            .map(|v| (v.total, v.used))
            .or_else(|| {
                get!(c"nvmlDeviceGetMemoryInfo", Get<Memory>, Memory::default())
                    .map(|v| (v.total, v.used))
            });
        if let Some((total, used)) = vram {
            if total > 0 && used <= total {
                device.kind = Some(GpuKind::Dedicated);
                m.vram_total_bytes = Some(total);
                m.vram_used_bytes = Some(used);
            } else {
                errors.push("NVML: geçersiz VRAM bilgisi".into());
            }
        }
        let temperature = Temperature {
            version: size_of::<Temperature>() as u32 | (1 << 24),
            sensor: 0, // NVML_TEMPERATURE_GPU
            celsius: 0,
        };
        m.temperature_celsius = get!(c"nvmlDeviceGetTemperatureV", Get<Temperature>, temperature)
            .map(|v| v.celsius as f32)
            .or_else(|| get!(c"nvmlDeviceGetTemperature", GetKind, 0, 0).map(|t| t as f32));
        // NVML_CLOCK_GRAPHICS and NVML_CLOCK_MEM, in MHz.
        m.core_clock_mhz = get!(c"nvmlDeviceGetClockInfo", GetKind, 0, 0).map(|v| v as f32);
        m.memory_clock_mhz = get!(c"nvmlDeviceGetClockInfo", GetKind, 0, 2).map(|v| v as f32);
        m.fan_speed_percent = get!(c"nvmlDeviceGetFanSpeed", Get<u32>, 0);
        let fan = FanSpeed {
            version: size_of::<FanSpeed>() as u32 | (1 << 24),
            fan: 0,
            rpm: 0,
        };
        m.fan_speed_rpm = get!(c"nvmlDeviceGetFanSpeedRPM", Get<FanSpeed>, fan).map(|v| v.rpm);
        m.power_draw_watts =
            get!(c"nvmlDeviceGetPowerUsage", Get<u32>, 0).map(|v| v as f32 / 1000.0);
        m.power_limit_watts =
            get!(c"nvmlDeviceGetPowerManagementLimit", Get<u32>, 0).map(|v| v as f32 / 1000.0);

        let mut media = |name: &CStr| {
            let function = symbol!(lib, name, Media)?;
            let (mut utilization, mut period_us) = (0, 0);
            // SAFETY: both media calls take two distinct unsigned int outputs.
            let status = unsafe { function(handle, &mut utilization, &mut period_us) };
            success(status, name, errors)
                .then_some(utilization)
                .and_then(percent)
        };
        m.activity.encoder_percent = media(c"nvmlDeviceGetEncoderUtilization");
        m.activity.decoder_percent = media(c"nvmlDeviceGetDecoderUtilization");
        if let Some(read) = symbol!(lib, c"nvmlDeviceGetProcessUtilization", Processes) {
            device.processes = processes(read, handle, samples, errors);
        }
        true
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: paired with a successful init, before lib is dropped.
        unsafe { (self.shutdown)() };
    }
}

fn percent(value: u32) -> Option<f32> {
    (value <= 100).then_some(value as f32)
}

fn success(status: Status, name: &CStr, errors: &mut Vec<String>) -> bool {
    match status {
        SUCCESS => true,
        NOT_SUPPORTED | FUNCTION_NOT_FOUND => false,
        _ => {
            errors.push(format!("{}: {status}", name.to_string_lossy()));
            false
        }
    }
}

fn processes(
    read: Processes,
    handle: Handle,
    samples: &mut ProcessSamples,
    errors: &mut Vec<String>,
) -> Option<Vec<GpuProcess>> {
    // Zero asks for the driver's entire history. Use the first batch only to
    // seed the cursor, including after suspend, so old PIDs aren't republished.
    let previous = samples.cursor.take();
    let since = previous.unwrap_or(0);
    let buffer = &mut samples.buffer;
    let mut count = buffer.len() as u32;
    // Reuse the last successful capacity, with bounded retries on growth.
    for _ in 0..3 {
        let output = if buffer.is_empty() {
            ptr::null_mut()
        } else {
            buffer.as_mut_ptr()
        };
        // SAFETY: null for sizing or count initialized records with nvml.h
        // layout. NVML receives capacity on entry and returns the written count.
        let status = unsafe { read(handle, output, &mut count, since) };
        if status == NOT_FOUND || (status == SUCCESS && count == 0) {
            samples.cursor = Some(since);
            return Some(Vec::new());
        }
        if status == INSUFFICIENT_SIZE {
            if count == 0 || count > 16_384 {
                break;
            }
            buffer.resize(count as usize, ProcessSample::default());
            continue;
        }
        if !success(status, c"nvmlDeviceGetProcessUtilization", errors) {
            return None;
        }
        if count as usize > buffer.len() {
            break;
        }
        let mut latest = BTreeMap::<u32, ProcessSample>::new();
        let mut newest = since;
        for &sample in &buffer[..count as usize] {
            if sample.timestamp_us <= since || sample.pid == 0 {
                continue;
            }
            newest = newest.max(sample.timestamp_us);
            if previous.is_none() {
                // The initial batch only establishes the cursor.
                continue;
            }
            let entry = latest.entry(sample.pid).or_default();
            if sample.timestamp_us > entry.timestamp_us {
                *entry = sample;
            }
        }
        samples.cursor = Some(newest);
        previous?;
        return Some(
            latest
                .into_values()
                .map(|v| GpuProcess {
                    pid: v.pid,
                    activity: GpuActivity {
                        usage_percent: percent(v.sm),
                        encoder_percent: percent(v.encoder),
                        decoder_percent: percent(v.decoder),
                        video_percent: None,
                    },
                })
                .collect(),
        );
    }
    errors.push("NVML: süreç örnekleri alınamadı".into());
    None
}
