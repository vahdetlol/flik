use super::Collector;
use crate::model::{
    Sample, SampleError,
    memory::{Memory, ZfsArc, ZramDevice},
};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const ZRAM_SCAN_INTERVAL: Duration = Duration::from_secs(5);
const INVALID_MEMINFO: SampleError = SampleError::InvalidData("/proc/meminfo verisi geçersiz");
const INVALID_ARCSTATS: SampleError = SampleError::InvalidData("ZFS ARC verisi geçersiz");
const INVALID_ZRAM: SampleError = SampleError::InvalidData("ZRAM verisi geçersiz");

#[derive(Default)]
pub(super) struct MemoryCollector {
    buffer: String,
    zram_paths: Vec<ZramPaths>,
    last_zram_scan: Option<Instant>,
}

impl Collector for MemoryCollector {
    type Output = Memory;

    fn collect(&mut self, sampled_at: Instant) -> Sample<Memory> {
        let MemInfo {
            total_bytes: Some(total_bytes),
            free_bytes: Some(free_bytes),
            cached_bytes: Some(mut cached_bytes),
            swap_total_bytes: Some(swap_total_bytes),
            swap_free_bytes: Some(swap_free_bytes),
            available_bytes,
            buffers_bytes,
            shared_bytes,
            slab_bytes,
        } = MemInfo::parse(read_text(&mut self.buffer, "/proc/meminfo")?)?
        else {
            return Err(INVALID_MEMINFO);
        };

        if total_bytes == 0 || free_bytes > total_bytes {
            return Err(INVALID_MEMINFO);
        }
        let swap_used_bytes = swap_total_bytes
            .checked_sub(swap_free_bytes)
            .ok_or(INVALID_MEMINFO)?;

        let mut available_bytes = match available_bytes {
            Some(bytes) => bytes,
            None => free_bytes
                .checked_add(cached_bytes)
                .ok_or(INVALID_MEMINFO)?,
        };
        let zfs_arc = read_zfs_arc(&mut self.buffer)?;
        if let Some(arc) = &zfs_arc {
            cached_bytes = cached_bytes
                .checked_add(arc.size_bytes)
                .ok_or(INVALID_ARCSTATS)?;
            let reclaimable_bytes = arc.size_bytes.saturating_sub(arc.min_size_bytes);
            available_bytes = available_bytes
                .checked_add(reclaimable_bytes)
                .ok_or(INVALID_ARCSTATS)?;
        }

        // btop uses MemFree for the used calculation when available exceeds total.
        let used_bytes = total_bytes - if available_bytes <= total_bytes {
            available_bytes
        } else {
            free_bytes
        };

        Ok(Memory {
            used_bytes,
            total_bytes,
            free_bytes,
            available_bytes,
            cached_bytes,
            buffers_bytes,
            shared_bytes,
            slab_bytes,
            swap_total_bytes,
            swap_used_bytes,
            swap_free_bytes,
            zram: self.read_zram(sampled_at)?,
            zfs_arc,
        })
    }
}

#[derive(Default)]
struct MemInfo {
    total_bytes: Option<u64>,
    free_bytes: Option<u64>,
    available_bytes: Option<u64>,
    cached_bytes: Option<u64>,
    buffers_bytes: Option<u64>,
    shared_bytes: Option<u64>,
    slab_bytes: Option<u64>,
    swap_total_bytes: Option<u64>,
    swap_free_bytes: Option<u64>,
}

impl MemInfo {
    fn parse(input: &str) -> Sample<Self> {
        let mut meminfo = Self::default();
        for line in input.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let field = match key {
                "MemTotal" => &mut meminfo.total_bytes,
                "MemFree" => &mut meminfo.free_bytes,
                "MemAvailable" => &mut meminfo.available_bytes,
                "Cached" => &mut meminfo.cached_bytes,
                "Buffers" => &mut meminfo.buffers_bytes,
                "Shmem" => &mut meminfo.shared_bytes,
                "Slab" => &mut meminfo.slab_bytes,
                "SwapTotal" => &mut meminfo.swap_total_bytes,
                "SwapFree" => &mut meminfo.swap_free_bytes,
                _ => continue,
            };
            let mut columns = value.split_ascii_whitespace();
            let (Some(amount), Some("kB")) = (columns.next(), columns.next()) else {
                return Err(INVALID_MEMINFO);
            };
            *field = Some(
                amount
                    .parse::<u64>()
                    .ok()
                    .and_then(|kib| kib.checked_mul(1024))
                    .ok_or(INVALID_MEMINFO)?,
            );
        }
        Ok(meminfo)
    }
}

fn read_zfs_arc(buffer: &mut String) -> Sample<Option<ZfsArc>> {
    let Some(input) = read_optional_text(buffer, "/proc/spl/kstat/zfs/arcstats")? else {
        return Ok(None);
    };
    let mut size_bytes = None;
    let mut min_size_bytes = None;
    for line in input.lines() {
        let mut columns = line.split_ascii_whitespace();
        let field = match columns.next() {
            Some("size") => &mut size_bytes,
            Some("c_min") => &mut min_size_bytes,
            _ => continue,
        };
        *field = Some(parse_bytes(columns.nth(1)).ok_or(INVALID_ARCSTATS)?);
        if let (Some(size_bytes), Some(min_size_bytes)) = (size_bytes, min_size_bytes) {
            return Ok(Some(ZfsArc {
                size_bytes,
                min_size_bytes,
            }));
        }
    }
    Err(INVALID_ARCSTATS)
}

struct ZramPaths {
    index: u32,
    disk_size: PathBuf,
    stats: PathBuf,
}

impl MemoryCollector {
    fn scan_zram(&mut self) -> Sample<()> {
        self.zram_paths.clear();
        let entries = match fs::read_dir("/sys/block") {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(index) = name
                .to_str()
                .and_then(|name| name.strip_prefix("zram"))
                .and_then(|index| index.parse::<u32>().ok())
            else {
                continue;
            };
            let mut disk_size = entry.path();
            let stats = disk_size.join("mm_stat");
            disk_size.push("disksize");
            self.zram_paths.push(ZramPaths {
                index,
                disk_size,
                stats,
            });
        }
        self.zram_paths.sort_unstable_by_key(|paths| paths.index);
        Ok(())
    }

    fn read_zram(&mut self, sampled_at: Instant) -> Sample<Vec<ZramDevice>> {
        if self.last_zram_scan.is_none_or(|last_scan| {
            sampled_at.saturating_duration_since(last_scan) >= ZRAM_SCAN_INTERVAL
        }) {
            self.scan_zram()?;
            self.last_zram_scan = Some(sampled_at);
        }

        let mut devices = Vec::new();
        for paths in &self.zram_paths {
            let Some(input) = read_optional_text(&mut self.buffer, &paths.disk_size)? else {
                continue;
            };
            let disk_size_bytes = input.trim().parse::<u64>().map_err(|_| INVALID_ZRAM)?;
            if disk_size_bytes == 0 {
                continue;
            }
            let Some(input) = read_optional_text(&mut self.buffer, &paths.stats)? else {
                continue;
            };
            let mut columns = input.split_ascii_whitespace();
            devices.push(ZramDevice {
                index: paths.index,
                disk_size_bytes,
                original_data_bytes: parse_bytes(columns.next()).ok_or(INVALID_ZRAM)?,
                compressed_data_bytes: parse_bytes(columns.next()).ok_or(INVALID_ZRAM)?,
                memory_used_bytes: parse_bytes(columns.next()).ok_or(INVALID_ZRAM)?,
            });
        }
        Ok(devices)
    }
}

fn read_text(buffer: &mut String, path: impl AsRef<Path>) -> io::Result<&str> {
    let mut file = File::open(path)?;
    buffer.clear();
    file.read_to_string(buffer)?;
    Ok(buffer)
}

fn read_optional_text(buffer: &mut String, path: impl AsRef<Path>) -> Sample<Option<&str>> {
    match read_text(buffer, path) {
        Ok(input) => Ok(Some(input)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn parse_bytes(column: Option<&str>) -> Option<u64> {
    column?.parse().ok()
}
