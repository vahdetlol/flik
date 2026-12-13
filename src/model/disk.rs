use super::SampleError;
use std::{collections::BTreeMap, path::PathBuf};

/// Three views of the same storage. Count drives from physical_disks, space
/// from filesystems and I/O at just one layer of the block device graph.
#[derive(Debug, Default)]
pub struct Disk {
    pub physical_disks: Vec<PhysicalDisk>,
    pub devices: BTreeMap<DeviceId, BlockDevice>,
    pub filesystems: Vec<Filesystem>,
    pub errors: Vec<(String, SampleError)>,
}

/// Linux major:minor. Valid within a snapshot, reusable after hotplug.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeviceId {
    pub major: u32,
    pub minor: u32,
}

#[derive(Debug)]
pub struct PhysicalDisk {
    /// Whole devices only. Paths with the same WWID or NVMe namespaces
    /// sharing a controller are grouped here.
    pub devices: Vec<DeviceId>,
    pub medium: Option<Medium>,
    pub temperature_celsius: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Medium {
    Hdd,
    Ssd,
    Nvme,
}

#[derive(Debug)]
pub struct BlockDevice {
    pub name: String,
    pub kind: DeviceKind,
    pub size_bytes: Option<u64>,
    /// Immediate dependencies, including the parent of a partition.
    pub backing_devices: Vec<DeviceId>,
    /// None for the first sample and after replacement or counter reset.
    pub io: Option<DiskIo>,
}

#[derive(Debug)]
pub enum DeviceKind {
    Disk,
    Partition { number: u32 },
    Lvm { name: String },
    DeviceMapper { name: String },
    Raid { level: Option<String> },
    Virtual,
}

#[derive(Debug)]
pub struct DiskIo {
    pub read_bytes_per_second: f64,
    pub write_bytes_per_second: f64,
    pub read_iops: f64,
    pub write_iops: f64,
    /// Completed reads and writes per second, excluding discard and flush.
    pub iops: f64,
    pub busy_percent: f32,
}

#[derive(Debug)]
pub struct Filesystem {
    pub fs_type: String,
    pub btrfs_uuid: Option<String>,
    /// Direct block devices, possibly several for a Btrfs filesystem.
    pub devices: Vec<DeviceId>,
    /// Bind mounts and subvolumes share a single capacity reading.
    pub mounts: Vec<Mount>,
    /// None while the background read is pending or if it failed.
    pub capacity: Option<Capacity>,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Mount {
    pub mount_point: PathBuf,
    pub root: PathBuf,
    pub source: PathBuf,
    pub mount_id: u64,
    /// st_dev can be anonymous, in particular for Btrfs subvolumes.
    pub device: DeviceId,
}

#[derive(Debug)]
pub struct Capacity {
    pub total_bytes: u64,
    pub used_bytes: u64,
    /// Includes blocks reserved for privileged users.
    pub free_bytes: u64,
    pub available_bytes: u64,
}
