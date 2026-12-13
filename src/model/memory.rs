pub struct Memory {
    pub used_bytes: u64,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub cached_bytes: u64,
    pub buffers_bytes: Option<u64>,
    pub shared_bytes: Option<u64>,
    pub slab_bytes: Option<u64>,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_free_bytes: u64,
    pub zram: Vec<ZramDevice>,
    pub zfs_arc: Option<ZfsArc>,
}

impl Memory {
    pub fn usage_percent(&self) -> f32 {
        100.0 * self.used_bytes as f32 / self.total_bytes.max(1) as f32
    }
}

/// A configured Linux zram block device.
pub struct ZramDevice {
    pub index: u32,
    pub disk_size_bytes: u64,
    pub original_data_bytes: u64,
    pub compressed_data_bytes: u64,
    /// Physical RAM allocated by the device, including allocator overhead.
    pub memory_used_bytes: u64,
}

pub struct ZfsArc {
    pub size_bytes: u64,
    pub min_size_bytes: u64,
}
