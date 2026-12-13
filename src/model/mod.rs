pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod memory;
pub mod network;
pub mod processes;
pub mod sensors;

use std::{fmt, io, time::Instant};

pub type Sample<T> = Result<T, SampleError>;

#[derive(Debug)]
pub enum SampleError {
    Inactive,
    InvalidData(&'static str),
    Read(io::Error),
}

impl From<io::Error> for SampleError {
    fn from(error: io::Error) -> Self {
        Self::Read(error)
    }
}

impl fmt::Display for SampleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Inactive => f.write_str("Devre dışı"),
            Self::InvalidData(message) => f.write_str(message),
            Self::Read(error) => fmt::Display::fmt(error, f),
        }
    }
}

/// One sampling round. A failed module never invalidates its siblings.
pub struct Snapshot {
    pub sampled_at: Instant,
    pub cpu: Sample<cpu::Cpu>,
    pub memory: Sample<memory::Memory>,
    pub gpu: Sample<gpu::Gpu>,
    pub disk: Sample<disk::Disk>,
    pub network: Sample<network::Network>,
    pub sensors: Sample<sensors::Sensors>,
    pub processes: Sample<processes::Processes>,
}

impl Snapshot {
    pub fn errors(&self) -> impl Iterator<Item = (&'static str, &SampleError)> {
        [
            ("cpu", self.cpu.as_ref().err()),
            ("memory", self.memory.as_ref().err()),
            ("gpu", self.gpu.as_ref().err()),
            ("disk", self.disk.as_ref().err()),
            ("network", self.network.as_ref().err()),
            ("sensors", self.sensors.as_ref().err()),
            ("processes", self.processes.as_ref().err()),
        ]
        .into_iter()
        .filter_map(|(name, error)| match error {
            None | Some(SampleError::Inactive) => None,
            Some(error) => Some((name, error)),
        })
    }
}
