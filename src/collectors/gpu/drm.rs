//! Read-only Linux DRM queries for facts not reliably available in sysfs.
//! Layouts follow include/uapi/drm/{amdgpu,i915,xe}_drm.h. No libdrm needed.

use super::sysfs::Adapter;
use crate::model::gpu::{GpuDevice, GpuDriver, GpuKind, GpuStatus};
use std::{
    fs::{self, File},
    io,
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt},
    },
    path::Path,
};

pub(super) fn query(adapter: &Adapter, device: &mut GpuDevice) {
    // No repeated node opens for APUs, integrated Intel devices or AMD cards
    // whose type we already know. A new fd is never kept across samples.
    if device.kind == Some(GpuKind::Integrated)
        || (adapter.driver == GpuDriver::Amdgpu && device.kind.is_some())
    {
        return;
    }
    let Some(node) = adapter.nodes.iter().find(|n| n.starts_with("renderD")) else {
        return;
    };
    if let Err(e) = query_node(adapter, node, device) {
        device.errors.push(format!("{node}: {e}"));
    }
}

fn query_node(adapter: &Adapter, node: &str, device: &mut GpuDevice) -> io::Result<()> {
    if adapter.status()? != GpuStatus::Active {
        return Ok(());
    }
    let file = File::open(Path::new("/dev/dri").join(node))?;
    let meta = file.metadata()?;
    let dev = fs::read_to_string(adapter.path.join("drm").join(node).join("dev"))?;
    // Check the opened DRM node against this PCI device again in case of
    // hotplug or a different /dev namespace. Linux splits extended minors.
    let major = (meta.rdev() >> 8) & 0xfff;
    let minor = (meta.rdev() & 0xff) | ((meta.rdev() >> 12) & 0xfff00);
    if !meta.file_type().is_char_device() || major != 226 || dev.trim() != format!("226:{minor}") {
        return Err(io::Error::other("DRM aygıtı değişti"));
    }
    match adapter.driver {
        GpuDriver::Amdgpu => device.kind = Some(amd_kind(&file)?),
        GpuDriver::I915 => intel_memory::<4>(&file, device)?,
        GpuDriver::Xe => intel_memory::<2>(&file, device)?,
        GpuDriver::Nvidia => {}
    }
    Ok(())
}

#[cfg(target_env = "musl")]
type Request = std::ffi::c_int;
#[cfg(not(target_env = "musl"))]
type Request = std::ffi::c_ulong;

unsafe extern "C" {
    fn ioctl(fd: std::ffi::c_int, request: Request, ...) -> std::ffi::c_int;
}

/// # Safety
/// The command, C layout and any nested pointers must match the driver's ABI.
/// The kernel may write the request and the indicated output buffers.
unsafe fn submit<T>(file: &File, command: u8, arg: &mut T) -> io::Result<()> {
    // DRM_IOW for AMDGPU_INFO, DRM_IOWR for the two Intel queries.
    let direction: u32 = if command != 0x45 {
        3 << 30
    } else if cfg!(any(
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "sparc",
        target_arch = "sparc64"
    )) {
        4 << 29
    } else {
        1 << 30
    };
    let request =
        direction | ((size_of::<T>() as u32) << 16) | (u32::from(b'd') << 8) | u32::from(command);
    // SAFETY: caller supplies the matching live buffers. ioctl is synchronous.
    if unsafe {
        ioctl(
            file.as_raw_fd(),
            request as Request,
            std::ptr::from_mut(arg),
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn amd_kind(file: &File) -> io::Result<GpuKind> {
    #[repr(C)]
    struct Info {
        output: u64,
        size: u32,
        query: u32,
        params: [u32; 4],
    }
    // Prefix of drm_amdgpu_info_device up to and including ids_flags.
    #[repr(C)]
    struct DeviceInfo {
        fields: [u32; 34],
        ids_flags: u64,
    }
    let mut data = DeviceInfo {
        fields: [0; 34],
        ids_flags: 0,
    };
    let mut info = Info {
        output: (&raw mut data) as u64,
        size: size_of::<DeviceInfo>() as u32,
        query: 0x16, // AMDGPU_INFO_DEV_INFO
        params: [0; 4],
    };
    // SAFETY: drm_amdgpu_info limits writes to return_size bytes of data.
    unsafe { submit(file, 0x45, &mut info)? };
    Ok(if data.ids_flags & 1 != 0 {
        // AMDGPU_IDS_FLAGS_FUSION
        GpuKind::Integrated
    } else {
        GpuKind::Dedicated
    })
}

// Both Intel memory region records have the same stride and field offsets.
// i915 reports free bytes, Xe reports used bytes. The reply headers differ.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Region {
    class: u16,
    instance: u16,
    page_size_or_reserved: u32,
    total: u64,
    accounted: u64,
    other: [u64; 8],
}

#[repr(C)]
struct Regions<const HEADER_WORDS: usize> {
    header: [u32; HEADER_WORDS],
    regions: [Region; 16],
}

fn intel_memory<const N: usize>(file: &File, device: &mut GpuDevice) -> io::Result<()> {
    let i915 = device.driver == GpuDriver::I915;
    let mut data = Regions {
        header: [0; N],
        regions: [Region::default(); 16],
    };
    let mut size = 0;
    for pass in 0..2 {
        let output = if pass == 0 { 0 } else { (&raw mut data) as u64 };
        let returned = if i915 {
            #[repr(C)]
            struct Item {
                id: u64,
                length: i32,
                flags: u32,
                output: u64,
            }
            #[repr(C)]
            struct Query {
                count: u32,
                flags: u32,
                items: u64,
            }
            let mut item = Item {
                id: 4,
                length: size as i32,
                flags: 0,
                output,
            };
            let mut query = Query {
                count: 1,
                flags: 0,
                items: (&raw mut item) as u64,
            };
            // SAFETY: one live drm_i915_query_item, length zero for sizing or
            // bounded by data below. No pointers survive the call.
            unsafe { submit(file, 0x79, &mut query)? };
            if item.length < 0 {
                return Err(io::Error::from_raw_os_error(item.length.saturating_neg()));
            }
            item.length as usize
        } else {
            #[repr(C)]
            struct Query {
                extensions: u64,
                id: u32,
                size: u32,
                output: u64,
                reserved: [u64; 2],
            }
            let mut query = Query {
                extensions: 0,
                id: 1,
                size: size as u32,
                output,
                reserved: [0; 2],
            };
            // SAFETY: drm_xe_device_query with MEM_REGIONS, same size invariant.
            unsafe { submit(file, 0x40, &mut query)? };
            query.size as usize
        };
        if returned < N * 4 || returned > size_of::<Regions<N>>() || (pass == 1 && size != returned)
        {
            return Err(io::Error::other("DRM bellek yanıtı boyutu geçersiz"));
        }
        size = returned;
    }

    let count = data.header[0] as usize;
    if count == 0 || count > (size - N * 4) / size_of::<Region>() {
        return Err(io::Error::other("DRM bellek bölgesi sayısı geçersiz"));
    }
    let mut total = 0u64;
    let mut used = 0u64;
    for region in &data.regions[..count] {
        if region.class != 1 {
            // DEVICE / VRAM only, never system RAM
            continue;
        }
        if region.total == 0 || region.accounted > region.total {
            return Err(io::Error::other("DRM bellek değeri geçersiz"));
        }
        let bytes = if i915 {
            region.total - region.accounted
        } else {
            region.accounted
        };
        total = total
            .checked_add(region.total)
            .ok_or_else(|| io::Error::other("VRAM taşması"))?;
        used += bytes; // bounded by the checked total
    }
    if total == 0 {
        device.kind = Some(GpuKind::Integrated);
    } else {
        device.kind = Some(GpuKind::Dedicated);
        device.metrics.vram_total_bytes = Some(total);
        // Without CAP_PERFMON or on old kernels i915 returns free == total.
        // There is no reliable way to distinguish this from an empty device.
        device.metrics.vram_used_bytes = (!i915 || used != 0).then_some(used);
    }
    Ok(())
}
