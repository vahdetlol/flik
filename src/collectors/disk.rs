use super::Collector;
use crate::model::{Sample, SampleError, disk::Disk};
use std::time::Instant;

#[derive(Default)]
pub(super) struct DiskCollector {
    #[cfg(target_os = "linux")]
    state: linux::State,
}

impl Collector for DiskCollector {
    type Output = Disk;

    #[cfg(target_os = "linux")]
    fn collect(&mut self, sampled_at: Instant) -> Sample<Disk> {
        self.state.sample(sampled_at)
    }

    #[cfg(not(target_os = "linux"))]
    fn collect(&mut self, _sampled_at: Instant) -> Sample<Disk> {
        Err(SampleError::Inactive)
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{Disk, Instant, Sample, SampleError};
    use crate::model::disk::{
        BlockDevice, Capacity, DeviceId, DeviceKind, DiskIo, Filesystem, Medium, Mount,
        PhysicalDisk,
    };
    use std::{
        collections::BTreeMap,
        ffi::{CString, OsStr, OsString, c_char, c_int, c_ulong},
        fs, io,
        os::unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawFd,
        },
        path::{Path, PathBuf},
        str,
        sync::{Arc, Mutex, Weak, mpsc},
        thread,
        time::Duration,
    };

    type Errors = Vec<(String, SampleError)>;
    const SECTOR_BYTES: u64 = 512;

    #[derive(Default)]
    pub(super) struct State {
        previous: BTreeMap<DeviceId, Baseline>,
        capacities: Probes<Arc<[Mount]>, Capacity>,
        temperatures: Probes<Sensor, f32>,
    }

    struct Baseline {
        inode: u64,
        diskseq: Option<u64>,
        at: Instant,
        counters: Counters,
    }

    struct Counters {
        reads: u64,
        sectors_read: u64,
        writes: u64,
        sectors_written: u64,
        busy_ms: u64,
    }

    impl Counters {
        fn parse(line: &str) -> Option<(DeviceId, &str, Self)> {
            let mut fields = line.split_ascii_whitespace();
            let id = DeviceId {
                major: fields.next()?.parse().ok()?,
                minor: fields.next()?.parse().ok()?,
            };
            let name = fields.next()?;
            // /proc/diskstats fields 1, 3, 5, 7, 10 after the device name.
            let counters = Self {
                reads: fields.next()?.parse().ok()?,
                sectors_read: fields.nth(1)?.parse().ok()?,
                writes: fields.nth(1)?.parse().ok()?,
                sectors_written: fields.nth(1)?.parse().ok()?,
                busy_ms: fields.nth(2)?.parse().ok()?,
            };
            Some((id, name, counters))
        }

        fn rates(&self, prev: &Self, elapsed: Duration) -> Option<DiskIo> {
            if elapsed.is_zero() {
                return None;
            }
            let seconds = elapsed.as_secs_f64();
            let rate = |now: u64, old| Some(now.checked_sub(old)? as f64 / seconds);
            let read_iops = rate(self.reads, prev.reads)?;
            let write_iops = rate(self.writes, prev.writes)?;
            // Linux counts sectors in 512-byte units even on native 4K drives.
            Some(DiskIo {
                read_bytes_per_second: rate(self.sectors_read, prev.sectors_read)?
                    * SECTOR_BYTES as f64,
                write_bytes_per_second: rate(self.sectors_written, prev.sectors_written)?
                    * SECTOR_BYTES as f64,
                read_iops,
                write_iops,
                iops: read_iops + write_iops,
                busy_percent: (rate(self.busy_ms, prev.busy_ms)? / 10.0).min(100.0) as f32,
            })
        }
    }

    impl State {
        pub(super) fn sample(&mut self, at: Instant) -> Sample<Disk> {
            let stats = fs::read_to_string("/proc/diskstats").inspect_err(|_| {
                self.capacities.pending.clear();
                self.temperatures.pending.clear();
            })?;
            let mut disk = Disk::default();
            let mut previous = std::mem::take(&mut self.previous);
            let mut drives = BTreeMap::new();
            let mut sensors = BTreeMap::new();

            for line in stats.lines() {
                let Some((id, name, counters)) = Counters::parse(line) else {
                    disk.errors
                        .push(("/proc/diskstats".into(), invalid("Geçersiz disk sayacı")));
                    continue;
                };
                let path = PathBuf::from(format!("/sys/dev/block/{}:{}", id.major, id.minor));
                let (mut device, inode, diskseq) = match inspect(&path, name, &mut disk.errors) {
                    Ok(info) => info,
                    Err(error) => {
                        disk.errors.push((name.into(), error));
                        continue;
                    }
                };
                if let Some(prev) = previous.remove(&id)
                    && (prev.inode, prev.diskseq) == (inode, diskseq)
                {
                    device.io =
                        counters.rates(&prev.counters, at.saturating_duration_since(prev.at));
                }
                self.previous.insert(
                    id,
                    Baseline {
                        inode,
                        diskseq,
                        at,
                        counters,
                    },
                );

                if matches!(device.kind, DeviceKind::Disk) {
                    let controller = fs::canonicalize(path.join("device")).ok();
                    let sensor = controller.as_deref()
                        .and_then(|dir| find_sensor(dir, &mut disk.errors));
                    let (key, medium) = identify(&path, controller, id, name, &mut disk.errors);
                    if let Some(sensor) = sensor {
                        sensors.insert(sensor, key.clone());
                    }
                    let drive = drives.entry(key).or_insert_with(|| PhysicalDisk {
                        devices: Vec::new(),
                        medium,
                        temperature_celsius: None,
                    });
                    drive.devices.push(id);
                }
                disk.devices.insert(id, device);
            }
            let mut temps = self.temperatures.poll(
                sensors.keys().cloned().collect(),
                2,
                temperature,
                |sensor| &sensor.input,
                &mut disk.errors,
            );
            for (sensor, key) in sensors {
                if let Some(value) = temps.remove(&sensor)
                    && let Some(drive) = drives.get_mut(&key)
                {
                    drive.temperature_celsius = Some(value);
                }
            }
            disk.physical_disks = drives.into_values().collect();
            match fs::read("/proc/self/mountinfo") {
                Ok(bytes) => {
                    disk.filesystems = filesystems(&bytes, &disk.devices, &mut disk.errors)
                }
                Err(error) => disk
                    .errors
                    .push(("/proc/self/mountinfo".into(), error.into())),
            }
            // Reuse the immutable work key only after comparing all mount IDs,
            // paths and sources. Avoid deep-cloning every bind mount each tick.
            let keys = disk.filesystems.iter().map(|fs| {
                let mounts = fs.mounts.as_slice();
                self.capacities.pending.get_key_value(mounts)
                    .map_or_else(|| Arc::from(mounts), |(key, _)| Arc::clone(key))
            }).collect::<Vec<_>>();
            let mut space = self.capacities.poll(
                keys,
                4,
                |mounts| capacity(mounts),
                |mounts| {
                    mounts
                        .first()
                        .map_or(Path::new("/proc/self/mountinfo"), |mount| {
                            mount.mount_point.as_path()
                        })
                },
                &mut disk.errors,
            );
            for fs in &mut disk.filesystems {
                fs.capacity = space.remove(fs.mounts.as_slice());
            }
            if disk.devices.is_empty() && disk.filesystems.is_empty() && !disk.errors.is_empty() {
                return Err(disk.errors.remove(0).1);
            }
            Ok(disk)
        }
    }

    fn invalid(message: &'static str) -> SampleError {
        SampleError::InvalidData(message)
    }

    fn device_id(value: &str) -> Option<DeviceId> {
        let (major, minor) = value.trim().split_once(':')?;
        Some(DeviceId {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
        })
    }

    fn attribute(path: PathBuf, errors: &mut Errors) -> Option<String> {
        match fs::read_to_string(&path) {
            Ok(value) => Some(value.trim().to_owned()).filter(|s| !s.is_empty()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                errors.push((path.display().to_string(), e.into()));
                None
            }
        }
    }

    fn entries(path: &Path, errors: &mut Errors) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        match fs::read_dir(path) {
            Ok(dir) => {
                for entry in dir {
                    match entry {
                        Ok(entry) => paths.push(entry.path()),
                        Err(e) => errors.push((path.display().to_string(), e.into())),
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => errors.push((path.display().to_string(), e.into())),
        }
        paths.sort();
        paths
    }

    fn members(dir: &Path, errors: &mut Errors) -> Vec<DeviceId> {
        let mut ids = Vec::new();
        for path in entries(dir, errors) {
            if let Some(id) = attribute(path.join("dev"), errors).and_then(|s| device_id(&s)) {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn inspect(
        path: &Path,
        name: &str,
        errors: &mut Errors,
    ) -> Sample<(BlockDevice, u64, Option<u64>)> {
        let real = fs::canonicalize(path)?;
        let inode = fs::metadata(&real)?.ino();
        // PARTNAME need not be UTF-8. Only the numeric fields and type matter.
        let bytes = fs::read(real.join("uevent"))?;
        let event = String::from_utf8_lossy(&bytes);
        let field = |prefix: &str| event.lines().find_map(|line| line.strip_prefix(prefix));
        if let Some(devname) = field("DEVNAME=")
            && devname != name
            && devname.replace('/', "!") != name
        {
            return Err(invalid("Disk örnekleme sırasında değişti"));
        }
        let diskseq = field("DISKSEQ=").and_then(|s| s.parse().ok());
        let size_bytes = attribute(real.join("size"), errors).and_then(|s| {
            let size = s
                .parse::<u64>()
                .ok()
                .and_then(|n| n.checked_mul(SECTOR_BYTES));
            if size.is_none() {
                errors.push((name.into(), invalid("Geçersiz aygıt boyutu")));
            }
            size
        });

        // Partition names are not reliably splittable (nvme0n1p1, md127p2, ...).
        let (kind, backing_devices) = if field("DEVTYPE=") == Some("partition") {
            let number = field("PARTN=")
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| invalid("Bölüm numarası okunamadı"))?;
            let parent = device_id(&fs::read_to_string(real.join("../dev"))?)
                .ok_or_else(|| invalid("Bölümün üst aygıtı okunamadı"))?;
            (DeviceKind::Partition { number }, vec![parent])
        } else {
            let backing = members(&real.join("slaves"), errors);
            let kind = if let Some(name) = attribute(real.join("dm/name"), errors) {
                if attribute(real.join("dm/uuid"), errors).is_some_and(|s| s.starts_with("LVM-")) {
                    DeviceKind::Lvm { name }
                } else {
                    DeviceKind::DeviceMapper { name }
                }
            } else if real.join("md").is_dir() {
                DeviceKind::Raid {
                    level: attribute(real.join("md/level"), errors),
                }
            } else if !backing.is_empty() || real.starts_with("/sys/devices/virtual/block") {
                DeviceKind::Virtual
            } else {
                DeviceKind::Disk
            };
            (kind, backing)
        };
        let device = BlockDevice {
            name: name.into(),
            kind,
            size_bytes,
            backing_devices,
            io: None,
        };
        Ok((device, inode, diskseq))
    }

    #[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
    enum DriveKey {
        Controller(PathBuf),
        Wwid(String),
        Device(DeviceId),
    }

    fn identify(
        path: &Path,
        controller: Option<PathBuf>,
        id: DeviceId,
        name: &str,
        errors: &mut Errors,
    ) -> (DriveKey, Option<Medium>) {
        // A single NVMe controller can expose several namespaces. An eMMC
        // card can also expose boot areas as separate whole block devices.
        if name.starts_with("nvme") || name.starts_with("mmcblk") {
            let key = controller
                .map(DriveKey::Controller)
                .unwrap_or(DriveKey::Device(id));
            return (key, name.starts_with("nvme").then_some(Medium::Nvme));
        }
        let key = attribute(path.join("wwid"), errors)
            .or_else(|| attribute(path.join("device/wwid"), errors))
            .map(DriveKey::Wwid)
            .unwrap_or(DriveKey::Device(id));
        let medium = match attribute(path.join("queue/rotational"), errors).as_deref() {
            Some("0") => Some(Medium::Ssd),
            Some("1") => Some(Medium::Hdd),
            _ => None,
        };
        (key, medium)
    }

    #[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
    struct Sensor {
        input: PathBuf,
        inode: u64,
    }

    fn find_sensor(device: &Path, errors: &mut Errors) -> Option<Sensor> {
        // A native NVMe multipath namespace points to a subsystem with
        // controller links. Its temperature lives on a controller.
        let controllers = if device
            .file_name()?
            .as_encoded_bytes()
            .starts_with(b"nvme-subsys")
        {
            entries(device, errors)
                .into_iter()
                .filter(|path| {
                    path.file_name()
                        .and_then(OsStr::to_str)
                        .and_then(|name| name.strip_prefix("nvme"))
                        .is_some_and(|n| n.parse::<u32>().is_ok())
                })
                .collect()
        } else {
            vec![device.to_owned()]
        };
        for controller in controllers {
            for dir in entries(&controller.join("hwmon"), errors) {
                if !matches!(
                    attribute(dir.join("name"), errors).as_deref(),
                    Some("nvme" | "drivetemp")
                ) {
                    continue;
                }
                let input = dir.join("temp1_input");
                match fs::metadata(&input) {
                    Ok(meta) => {
                        return Some(Sensor {
                            inode: meta.ino(),
                            input,
                        });
                    }
                    Err(e) => errors.push((input.display().to_string(), e.into())),
                }
            }
        }
        None
    }

    fn temperature(sensor: &Sensor) -> Sample<f32> {
        let value = fs::read_to_string(&sensor.input)?
            .trim()
            .parse::<i32>()
            .map_err(|_| invalid("Geçersiz disk sıcaklığı"))?;
        Ok(value as f32 / 1000.0)
    }

    // mountinfo escapes whitespace and backslashes with octal sequences.
    // Keep paths as bytes so a non-UTF-8 mount cannot invalidate its siblings.
    fn unescape(mut raw: &[u8]) -> PathBuf {
        let mut bytes = Vec::with_capacity(raw.len());
        while let Some((&byte, rest)) = raw.split_first() {
            raw = rest;
            if byte == b'\\'
                && let [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', tail @ ..] = raw
            {
                bytes.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
                raw = tail;
            } else {
                bytes.push(byte);
            }
        }
        PathBuf::from(OsString::from_vec(bytes))
    }

    struct MountFields<'a> {
        fs_type: &'a str,
        device: DeviceId,
        mount_id: u64,
        root: &'a [u8],
        mount_point: &'a [u8],
        source: &'a [u8],
    }

    fn parse_mount(line: &[u8]) -> Option<MountFields<'_>> {
        let mut fields = line.split(|&b| b == b' ');
        let mount_id = str::from_utf8(fields.next()?).ok()?.parse().ok()?;
        let device = device_id(str::from_utf8(fields.nth(1)?).ok()?)?;
        let root = fields.next()?;
        let mount_point = fields.next()?;
        fields.find(|&field| field == b"-")?;
        let fs_type = str::from_utf8(fields.next()?).ok()?;
        Some(MountFields {
            fs_type,
            mount_point,
            root,
            source: fields.next()?,
            mount_id,
            device,
        })
    }

    #[derive(Eq, Ord, PartialEq, PartialOrd)]
    enum FilesystemKey {
        Device(DeviceId),
        Btrfs(String),
        Source(PathBuf),
    }

    fn device_sources(devices: &BTreeMap<DeviceId, BlockDevice>) -> BTreeMap<PathBuf, DeviceId> {
        let mut sources = BTreeMap::new();
        for (&id, dev) in devices {
            sources.insert(Path::new("/dev").join(&dev.name), id);
            if let DeviceKind::DeviceMapper { name } | DeviceKind::Lvm { name } = &dev.kind {
                sources.insert(Path::new("/dev/mapper").join(name), id);
            }
        }
        sources
    }

    fn btrfs_pools(errors: &mut Errors) -> BTreeMap<String, Vec<DeviceId>> {
        let mut pools = BTreeMap::new();
        for dir in entries(Path::new("/sys/fs/btrfs"), errors) {
            if dir.file_name() == Some(OsStr::new("features")) {
                continue;
            }
            let ids = members(&dir.join("devices"), errors);
            if let Some(uuid) = dir.file_name().and_then(OsStr::to_str) {
                pools.insert(uuid.to_owned(), ids);
            }
        }
        pools
    }

    fn filesystems(
        bytes: &[u8],
        devices: &BTreeMap<DeviceId, BlockDevice>,
        errors: &mut Errors,
    ) -> Vec<Filesystem> {
        // Never resolve a path supplied by a mount on the sampler thread.
        let mut sources = None;
        let mut pools = None;
        let mut groups = BTreeMap::new();
        for line in bytes.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
            let Some(mount) = parse_mount(line) else {
                errors.push((
                    "/proc/self/mountinfo".into(),
                    invalid("Geçersiz bağlama kaydı"),
                ));
                continue;
            };
            // Defer all path allocation for pseudo and network mounts.
            // Escaped sources still go through the byte-preserving parser.
            let fs_type = mount.fs_type;
            let known = devices.contains_key(&mount.device);
            if !known && fs_type != "btrfs"
                && !Path::new(OsStr::from_bytes(mount.source)).starts_with("/dev")
                && !mount.source.contains(&b'\\')
            {
                continue;
            }
            let source = unescape(mount.source);
            let id = known
                .then_some(mount.device)
                .or_else(|| {
                    sources.get_or_insert_with(|| device_sources(devices)).get(&source).copied()
                });
            // Btrfs gives subvolumes distinct anonymous dev_t values. Use the
            // pool UUID and its actual members, falling back to the source.
            let pool = if let Some(id) = id.filter(|_| fs_type == "btrfs") {
                pools.get_or_insert_with(|| btrfs_pools(errors))
                    .iter()
                    .find(|(_, ids)| ids.contains(&id))
            } else {
                None
            };
            let key = if let Some((uuid, _)) = pool {
                FilesystemKey::Btrfs(uuid.clone())
            } else if let Some(id) = id {
                FilesystemKey::Device(id)
            } else if fs_type == "btrfs" || source.starts_with("/dev") {
                FilesystemKey::Source(source.clone())
            } else {
                // Only disk-backed mounts. Skip pseudo, network and automount filesystems.
                continue;
            };
            let fs = groups.entry(key).or_insert_with(|| Filesystem {
                fs_type: fs_type.into(),
                btrfs_uuid: pool.map(|(uuid, _)| uuid.clone()),
                devices: pool
                    .map(|(_, ids)| ids.clone())
                    .unwrap_or_else(|| id.into_iter().collect()),
                mounts: Vec::new(),
                capacity: None,
            });
            fs.mounts.push(Mount {
                mount_point: unescape(mount.mount_point),
                root: unescape(mount.root),
                source,
                mount_id: mount.mount_id,
                device: mount.device,
            });
        }
        for fs in groups.values_mut() {
            fs.mounts.sort();
        }
        groups.into_values().collect()
    }

    fn capacity(mounts: &[Mount]) -> Sample<Capacity> {
        let mut last_error = invalid("Bağlama noktası yok");
        for mount in mounts {
            match space_at(mount) {
                Ok(value) => return Ok(value),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }

    fn space_at(mount: &Mount) -> Sample<Capacity> {
        // Pin the visible mount and check its ID, even for overmounts and
        // Btrfs subvolumes where stat().st_dev may differ from mountinfo.
        const O_PATH: c_int = if cfg!(any(target_arch = "sparc", target_arch = "sparc64")) {
            0x1000000
        } else {
            0o10000000
        };
        let handle = fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_PATH)
            .open(&mount.mount_point)?;
        let fd = handle.as_raw_fd();
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))?;
        let id = info
            .lines()
            .find_map(|line| line.strip_prefix("mnt_id:")?.trim().parse::<u64>().ok());
        if id != Some(mount.mount_id) {
            return Err(invalid("Bağlama noktası değişti"));
        }
        let path = CString::new(format!("/proc/self/fd/{fd}"))
            .map_err(|_| invalid("Geçersiz bağlama yolu"))?;

        // Linux libc statvfs prefix. Select the large-file ABI on 32-bit
        // glibc; musl already uses 64-bit block counts. Reserve space for
        // the file counts, fsid, flags, name limit and ABI-specific padding.
        #[repr(C)]
        struct StatVfs {
            block_size: c_ulong,
            fragment_size: c_ulong,
            blocks: u64,
            free: u64,
            available: u64,
            tail: std::mem::MaybeUninit<[u64; 12]>,
        }
        unsafe extern "C" {
            #[cfg_attr(
                all(target_pointer_width = "32", not(target_env = "musl")),
                link_name = "statvfs64"
            )]
            fn statvfs(path: *const c_char, result: *mut StatVfs) -> c_int;
        }
        let mut stat = std::mem::MaybeUninit::<StatVfs>::uninit();
        // SAFETY: path stays NUL-terminated and live throughout the call.
        // The output has C alignment and room for the complete Linux struct.
        if unsafe { statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: success initializes the prefix; the opaque tail is never read.
        let stat = unsafe { stat.assume_init() };
        let unit = stat.fragment_size as u64;
        if unit == 0 || stat.free > stat.blocks {
            return Err(invalid("Geçersiz statvfs blok sayısı"));
        }
        let bytes = |n: u64| {
            n.checked_mul(unit)
                .ok_or_else(|| invalid("Disk boyutu taştı"))
        };
        let total_bytes = bytes(stat.blocks)?;
        let free_bytes = bytes(stat.free)?;
        Ok(Capacity {
            total_bytes,
            used_bytes: total_bytes - free_bytes,
            free_bytes,
            available_bytes: bytes(stat.available)?,
        })
    }

    // statvfs and hwmon can sleep inside the kernel. Keep separate bounded
    // pools, never wait on the sampler and never join a stuck worker on exit.
    // Each key has at most one outstanding read. Removing a key drops its
    // receiver, so late results cannot be published for a replacement mount.
    struct Probes<K, V> {
        queue: Option<mpsc::SyncSender<Job<K, V>>>,
        workers: Weak<Mutex<mpsc::Receiver<Job<K, V>>>>,
        outstanding: Arc<()>,
        pending: BTreeMap<K, (Instant, mpsc::Receiver<Sample<V>>)>,
    }

    struct Job<K, V> {
        key: K,
        submitted: Instant,
        reply: mpsc::SyncSender<Sample<V>>,
        // Kept even after a mount disappears, until the kernel read returns.
        _outstanding: Arc<()>,
    }

    const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
    const QUEUE_CAPACITY: usize = 256;

    impl<K, V> Default for Probes<K, V> {
        fn default() -> Self {
            Self {
                queue: None,
                workers: Weak::new(),
                outstanding: Arc::new(()),
                pending: BTreeMap::new(),
            }
        }
    }

    impl<K, V> Probes<K, V>
    where
        K: Clone + Ord + Send + 'static,
        V: Send + 'static,
    {
        fn ensure_workers(
            &mut self,
            count: usize,
            read: fn(&K) -> Sample<V>,
        ) -> io::Result<()> {
            // Each running worker holds exactly one strong reference. The
            // sampler retains none, so losing all readers disconnects the queue.
            let running = self.workers.strong_count();
            if running >= count {
                return Ok(());
            }
            let rx = self.workers.upgrade().unwrap_or_else(|| {
                let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
                self.queue = Some(tx);
                let rx = Arc::new(Mutex::new(rx));
                self.workers = Arc::downgrade(&rx);
                rx
            });
            for _ in running..count {
                let rx = Arc::clone(&rx);
                thread::Builder::new()
                    .name("flik-disk".into())
                    .spawn(move || {
                        loop {
                            // Only idle workers share this lock. Release before doing I/O.
                            let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                            let Ok(job) = job else { break };
                            if job.submitted.elapsed() < PROBE_TIMEOUT {
                                let value = read(&job.key);
                                if job.submitted.elapsed() < PROBE_TIMEOUT {
                                    let _ = job.reply.send(value);
                                    continue;
                                }
                            }
                            let _ = job
                                .reply
                                .send(Err(io::Error::from(io::ErrorKind::TimedOut).into()));
                        }
                    })?;
            }
            Ok(())
        }

        fn poll(
            &mut self,
            mut keys: Vec<K>,
            limit: usize,
            read: fn(&K) -> Sample<V>,
            path: fn(&K) -> &Path,
            errors: &mut Errors,
        ) -> BTreeMap<K, V> {
            let mut old = std::mem::take(&mut self.pending);
            let mut results = BTreeMap::new();
            // Give previously skipped mounts a turn if the bounded queue filled.
            if keys.len() > QUEUE_CAPACITY {
                keys.sort_by_key(|key| old.contains_key(key));
            }
            for key in keys {
                if let Some((start, rx)) = old.remove(&key) {
                    match rx.try_recv() {
                        Ok(Ok(value)) => {
                            results.insert(key.clone(), value);
                        }
                        Ok(Err(e)) => errors.push((path(&key).display().to_string(), e)),
                        Err(mpsc::TryRecvError::Empty) => {
                            if start.elapsed() >= PROBE_TIMEOUT {
                                errors.push((
                                    path(&key).display().to_string(),
                                    io::Error::from(io::ErrorKind::TimedOut).into(),
                                ));
                            }
                            self.pending.insert(key, (start, rx));
                            continue;
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            errors.push((
                                path(&key).display().to_string(),
                                invalid("Disk okuyucusu durdu"),
                            ));
                        }
                    }
                }
                // One reference per queued/running read plus our own, which
                // accounts for the job about to be submitted. A removed mount
                // can still occupy a worker even after its receiver was dropped.
                let needed = Arc::strong_count(&self.outstanding).min(limit);
                if let Err(e) = self.ensure_workers(needed, read) {
                    errors.push(("flik-disk".into(), e.into()));
                    if self.workers.strong_count() == 0 {
                        break;
                    }
                }
                let Some(queue) = &self.queue else { break };
                let (reply, rx) = mpsc::sync_channel(1);
                let submitted = Instant::now();
                let job = Job {
                    key: key.clone(),
                    submitted,
                    reply,
                    _outstanding: Arc::clone(&self.outstanding),
                };
                match queue.try_send(job) {
                    Ok(()) => {
                        self.pending.insert(key, (submitted, rx));
                    }
                    Err(mpsc::TrySendError::Full(_)) => {
                        errors.push((
                            path(&key).display().to_string(),
                            invalid("Disk okuma kuyruğu dolu"),
                        ));
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        self.queue = None;
                        errors.push((
                            path(&key).display().to_string(),
                            invalid("Disk okuma kuyruğu kapandı"),
                        ));
                    }
                }
            }
            results
        }
    }
}
