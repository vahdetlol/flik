use super::Collector;
use crate::model::{Sample, gpu::Gpu};
use std::time::Instant;

#[cfg(target_os = "linux")]
mod drm;
#[cfg(target_os = "linux")]
mod fdinfo;
#[cfg(target_os = "linux")]
mod nvml;
#[cfg(target_os = "linux")]
mod sysfs;
#[cfg(target_os = "linux")]
pub(super) use sysfs::power_status;

#[cfg(target_os = "linux")]
use crate::model::gpu::{GpuDevice, GpuDriver, GpuKind, GpuStatus};

#[derive(Default)]
pub(super) struct GpuCollector {
    #[cfg(target_os = "linux")]
    pub(super) pids: Vec<u32>,
    #[cfg(target_os = "linux")]
    devices: std::collections::BTreeMap<sysfs::Adapter, DeviceState>,
    #[cfg(target_os = "linux")]
    session: Option<nvml::Session>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct DeviceState {
    name: String,
    kind: Option<GpuKind>,
    energy: Option<sysfs::Energy>,
    clients: fdinfo::Clients,
    nvml: nvml::ProcessSamples,
}

impl Collector for GpuCollector {
    type Output = Gpu;

    #[cfg(not(target_os = "linux"))]
    fn collect(&mut self, _sampled_at: Instant) -> Sample<Gpu> {
        Err(crate::model::SampleError::Inactive)
    }

    #[cfg(target_os = "linux")]
    fn collect(&mut self, sampled_at: Instant) -> Sample<Gpu> {
        // Rebuild the set each round. Unplugging, rebinding and reusing a PCI
        // address with a new sysfs inode all invalidate the old counters.
        let mut previous = std::mem::take(&mut self.devices);
        let mut nvml = self.session.take().map(Ok);
        let mut gpu = Gpu::default();
        let adapters = sysfs::discover(&mut gpu.errors)?;
        let clients = fdinfo::scan(&adapters, &self.pids, &mut gpu.errors);
        // Repeated NVML initialization can leak an eventfd per round. Only
        // reuse a session for the same PCI devices, including their sysfs inodes.
        if adapters
            .iter()
            .filter(|a| a.driver == GpuDriver::Nvidia)
            .ne(previous.keys().filter(|a| a.driver == GpuDriver::Nvidia))
        {
            nvml = None;
        }
        let mut reusable = true;

        for (adapter, current) in adapters.into_iter().zip(clients) {
            let mut state = previous.remove(&adapter).unwrap_or_else(|| DeviceState {
                name: adapter.name(),
                ..DeviceState::default()
            });
            let mut errors = Vec::new();
            let status = adapter.sample_status(&mut errors);
            let mut device = GpuDevice {
                pci_address: adapter.address.clone(),
                driver: adapter.driver,
                name: state.name,
                kind: state.kind,
                status,
                metrics: Default::default(),
                processes: None,
                errors,
            };

            if status != GpuStatus::Active {
                // Keep only static identity through suspension.
                state = DeviceState::default();
            } else if adapter.driver == GpuDriver::Nvidia {
                // An open session can keep a runtime-managed laptop GPU awake.
                reusable &= adapter.runtime_d3_disabled();
                let session = nvml.get_or_insert_with(nvml::Session::open);
                // Loading the driver can take time. Recheck before attaching.
                device.status = adapter.sample_status(&mut device.errors);
                let mut samples = std::mem::take(&mut state.nvml);
                if device.status == GpuStatus::Active {
                    match session {
                        Ok(session) => {
                            reusable &= session.sample(&mut device, &mut samples);
                            state.nvml = samples;
                        }
                        Err(error) => device.errors.push(error.clone()),
                    }
                }
            } else {
                sysfs::sample(&adapter, &mut device, sampled_at, &mut state.energy);
                drm::query(&adapter, &mut device);
                state.clients.update(current, sampled_at, &mut device);
            }

            state.name = device.name.clone();
            state.kind = device.kind;
            self.devices.insert(adapter, state);
            gpu.devices.push(device);
        }
        if reusable
            && gpu.devices.iter().any(|d| {
                d.driver == GpuDriver::Nvidia && d.status == GpuStatus::Active
            })
        {
            self.session = nvml.and_then(Result::ok);
        }
        Ok(gpu)
    }
}
