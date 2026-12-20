mod cpu;
mod disk;
pub mod extra;
mod gpu;
mod memory;
mod network;
mod processes;
mod sensors;

use crate::model::{Sample, Snapshot};
use std::time::Instant;

/// Each collector owns its state between calls, including any counter baselines.
trait Collector {
    type Output;

    fn collect(&mut self, sampled_at: Instant) -> Sample<Self::Output>;
}

#[derive(Default)]
pub struct Collectors {
    cpu: cpu::CpuCollector,
    memory: memory::MemoryCollector,
    gpu: gpu::GpuCollector,
    disk: disk::DiskCollector,
    network: network::NetworkCollector,
    sensors: sensors::SensorsCollector,
    processes: processes::ProcessesCollector,
}

impl Collectors {
    pub fn sample(&mut self, sampled_at: Instant) -> Snapshot {
        let cpu = self.cpu.collect(sampled_at);
        let memory = self.memory.collect(sampled_at);
        // Share only successful, current-round totals. Keep the PID walk close
        // to the CPU reading, before potentially slow driver and disk queries.
        let ticks = cpu
            .as_ref()
            .ok()
            .and_then(|c| Some((self.cpu.total_ticks()?, c.logical_core_count())));
        self.processes
            .set_totals(ticks, memory.as_ref().ok().map(|m| m.total_bytes));
        let mut processes = self.processes.collect(sampled_at);
        #[cfg(target_os = "linux")]
        {
            self.gpu.pids = std::mem::take(&mut self.processes.pids);
        }
        let gpu = self.gpu.collect(sampled_at);
        #[cfg(target_os = "linux")]
        {
            self.processes.pids = std::mem::take(&mut self.gpu.pids);
        }
        if let (Ok(table), Ok(gpu)) = (&mut processes, &gpu) {
            let mut usage = std::collections::HashMap::<u32, f32>::new();
            for device in &gpu.devices {
                for client in device.processes.iter().flatten() {
                    if let Some(percent) = client.activity.usage_percent {
                        *usage.entry(client.pid).or_default() += percent;
                    }
                }
            }
            if !usage.is_empty() {
                for process in &mut table.entries {
                    process.gpu_percent = usage.get(&process.id.pid).copied();
                }
            }
        }
        Snapshot {
            sampled_at,
            cpu,
            memory,
            gpu,
            disk: self.disk.collect(sampled_at),
            network: self.network.collect(sampled_at),
            sensors: self.sensors.collect(sampled_at),
            processes,
        }
    }
}
