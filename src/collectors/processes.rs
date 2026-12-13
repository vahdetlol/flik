//! Linux /proc process sampling. Only UserProcessAction::execute can send a signal.

use super::Collector;
use crate::model::{
    Sample, SampleError,
    processes::{
        Process, ProcessId, ProcessIo, ProcessReadError, ProcessSignal, Processes, UserProcessAction,
    },
};
use std::{
    collections::HashMap,
    ffi::{CStr, c_char, c_int, c_long, c_ulong},
    fmt::Write as _,
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const COMMAND_LIMIT: usize = 8192;
const PROC_ROOT: &str = "/proc/";

#[derive(Default)]
pub(super) struct ProcessesCollector {
    // Include even PIDs whose stat or credentials are unreadable. DRM access
    // has its own permission checks and must not depend on successful parsing.
    pub(super) pids: Vec<u32>,
    cache: HashMap<u32, CachedProcess>,
    previous_cpu: Option<CpuTotal>,
    current_cpu: Option<CpuTotal>,
    current_ram_bytes: Option<u64>,
    users: Users,
    command_buffer: Vec<u8>,
}

impl ProcessesCollector {
    pub(super) fn set_totals(&mut self, cpu: Option<(u64, usize)>, ram_bytes: Option<u64>) {
        self.current_cpu = cpu.map(|(ticks, cpus)| CpuTotal { ticks, cpus });
        self.current_ram_bytes = ram_bytes;
    }
}

impl Collector for ProcessesCollector {
    type Output = Processes;

    fn collect(&mut self, sampled_at: Instant) -> Sample<Processes> {
        self.pids.clear();
        let mut errors = Errors::default();
        read_pids(&mut self.pids, &mut errors)?;
        let incomplete = !errors.0.is_empty();
        let system = SystemSample::read(
            &mut self.previous_cpu,
            self.current_cpu.take(),
            self.current_ram_bytes.take(),
            &mut errors,
        )?;
        let users = errors
            .optional(None, "/etc/passwd", self.users.refresh())
            .map(|()| &self.users.names);

        // Keep the stat name borrowed until the cache has compared it. Reuse both
        // buffers and the path for the entire walk, and never keep per-PID fds.
        let mut stat_buffer = [0; 4096];
        let mut detail_buffer = [0; 4096];
        let mut path = String::with_capacity(24);
        path.push_str(PROC_ROOT);
        let mut entries = Vec::with_capacity(self.pids.len());
        for &pid in &self.pids {
            path.truncate(PROC_ROOT.len());
            let _ = write!(path, "{pid}");
            let (dir, stat) = match open_process(&path, pid, &mut stat_buffer) {
                Ok(process) => process,
                Err(e) if vanished(&e) => continue,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    errors.record(
                        Some(pid),
                        "stat",
                        SampleError::InvalidData("Süreç stat verisi geçersiz"),
                    );
                    continue;
                }
                Err(e) => {
                    errors.record(Some(pid), "stat", SampleError::Read(e));
                    continue;
                }
            };

            let cached = self
                .cache
                .entry(pid)
                .or_insert_with(|| CachedProcess::new(&stat));
            if cached.id != stat.id {
                *cached = CachedProcess::new(&stat);
            }
            let mut files = ProcessFiles {
                dir,
                pid,
                buffer: &mut detail_buffer,
                errors: &mut errors,
                gone: false,
            };
            cached.refresh_metadata(&mut files, &stat, sampled_at, &mut self.command_buffer);
            if files.gone {
                continue;
            }
            let io = cached.read_io(&mut files, sampled_at);
            let rss_bytes = match stat.rss_pages.and_then(|n| n.checked_mul(system.page_bytes)) {
                Some(bytes) if system.ram_bytes.is_none_or(|total| bytes < total) => Some(bytes),
                _ => files.read("statm", |dir, buf| read_statm(dir, buf, system.page_bytes)),
            };
            if files.gone {
                continue;
            }
            cached.seen = true;
            let uptime = system.uptime_seconds.and_then(|seconds| {
                let start = stat.id.start_time_ticks as f64 / system.ticks_per_second;
                Duration::try_from_secs_f64(seconds - start).ok()
            });
            let cpu_average_percent = uptime.filter(|t| !t.is_zero()).map(|t| {
                (100.0 * stat.cpu_ticks as f64 / system.ticks_per_second / t.as_secs_f64()) as f32
            });
            let previous = cached.cpu_ticks.replace(stat.cpu_ticks);
            let (cpu_percent, cpu_total_percent) = previous
                .and_then(|old| stat.cpu_ticks.checked_sub(old))
                .zip(system.cpu_delta.as_ref())
                .map(|(ticks, total)| {
                    let share = 100.0 * ticks.min(total.ticks) as f64 / total.ticks as f64;
                    ((share * total.cpus as f64) as f32, share as f32)
                })
                .unzip();

            entries.push(Process {
                id: stat.id,
                ppid: stat.ppid,
                name: Arc::clone(&cached.name),
                command_line: cached.command.clone(),
                command_line_truncated: cached.command_truncated,
                uid: cached.uid,
                user: cached.uid.and_then(|uid| users?.get(&uid)).cloned(),
                cpu_percent,
                cpu_total_percent,
                cpu_average_percent,
                rss_bytes,
                ram_percent: rss_bytes
                    .zip(system.ram_bytes)
                    .map(|(rss, total)| (100.0 * rss as f64 / total as f64) as f32),
                virtual_memory_bytes: stat.virtual_memory_bytes,
                threads: stat.threads,
                state: stat.state,
                nice: stat.nice,
                priority: stat.priority,
                uptime,
                io,
            });
        }
        self.cache.retain(|_, p| std::mem::take(&mut p.seen));
        if incomplete {
            // Other users of the directory listing must retry a partial walk.
            self.pids.clear();
        }
        // A short burst of processes should not permanently inflate retain() scans.
        let live = self.cache.len().max(64);
        if self.cache.capacity() > live.saturating_mul(4) {
            self.cache.shrink_to(live * 2);
        }
        if self.pids.capacity() > self.pids.len().max(64) * 4 {
            self.pids.shrink_to(self.pids.len() * 2);
        }
        if entries.capacity() > live.saturating_mul(4) {
            entries.shrink_to(live);
        }
        Ok(Processes {
            entries,
            errors: errors.0,
        })
    }
}

#[cfg(target_os = "linux")]
fn read_pids(pids: &mut Vec<u32>, errors: &mut Errors) -> io::Result<()> {
    // Borrow names directly from getdents instead of allocating an OsString per PID.
    let mut buffer = [std::mem::MaybeUninit::uninit(); 16384];
    let mut proc = rustix::fs::RawDir::new(File::open(PROC_ROOT)?, &mut buffer);
    while let Some(entry) = proc.next() {
        match entry {
            Ok(entry) => {
                if let Some(pid) = entry.file_name().to_str().ok().and_then(|s| s.parse().ok()) {
                    pids.push(pid);
                }
            }
            Err(rustix::io::Errno::INTR) => continue,
            Err(error) => {
                errors.record(None, "/proc", io::Error::from(error).into());
                break;
            }
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn read_pids(pids: &mut Vec<u32>, errors: &mut Errors) -> io::Result<()> {
    for entry in fs::read_dir(PROC_ROOT)? {
        if let Some(entry) = errors.optional(None, "/proc", entry.map_err(SampleError::Read))
            && let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse().ok())
        {
            pids.push(pid);
        }
    }
    Ok(())
}

/// Partial failures are local to this snapshot. Thousands of identical EACCES
/// results should cost one diagnostic, without allocating paths or error strings.
#[derive(Default)]
struct Errors(Vec<ProcessReadError>);

impl Errors {
    fn optional<T>(&mut self, pid: Option<u32>, source: &'static str, value: Sample<T>) -> Option<T> {
        match value {
            Ok(value) => Some(value),
            Err(error) => {
                self.record(pid, source, error);
                None
            }
        }
    }

    fn record(&mut self, pid: Option<u32>, source: &'static str, error: SampleError) {
        let same_error = |entry: &&mut ProcessReadError| {
            entry.source == source && match (&entry.error, &error) {
                (SampleError::Read(a), SampleError::Read(b)) => {
                    a.kind() == b.kind() && a.raw_os_error() == b.raw_os_error()
                }
                (SampleError::InvalidData(a), SampleError::InvalidData(b)) => a == b,
                _ => false,
            }
        };
        if let Some(entry) = self.0.iter_mut().find(same_error) {
            entry.count += 1;
        } else {
            self.0.push(ProcessReadError {
                source,
                first_pid: pid,
                error,
                count: 1,
            });
        }
    }
}

struct CpuTotal {
    ticks: u64,
    cpus: usize,
}

impl CpuTotal {
    fn read() -> Sample<Self> {
        const INVALID: SampleError = SampleError::InvalidData("/proc/stat CPU verisi geçersiz");
        let text = fs::read_to_string("/proc/stat")?;
        let mut lines = text.lines();
        let mut fields = lines.next().ok_or(INVALID)?.split_ascii_whitespace();
        if fields.next() != Some("cpu") {
            return Err(INVALID);
        }
        // btop 1.4.8: user through steal. Guest ticks are already included.
        let mut ticks = 0_u64;
        for _ in 0..8 {
            let value = fields.next().and_then(|s| s.parse().ok()).ok_or(INVALID)?;
            ticks = ticks.checked_add(value).ok_or(INVALID)?;
        }
        let cpus = lines.take_while(|line| line.starts_with("cpu")).count();
        if cpus == 0 {
            return Err(INVALID);
        }
        Ok(Self { ticks, cpus })
    }
}

struct SystemSample {
    page_bytes: u64,
    ticks_per_second: f64,
    uptime_seconds: Option<f64>,
    ram_bytes: Option<u64>,
    cpu_delta: Option<CpuTotal>,
}

impl SystemSample {
    fn read(
        previous: &mut Option<CpuTotal>,
        current: Option<CpuTotal>,
        ram_bytes: Option<u64>,
        errors: &mut Errors,
    ) -> Sample<Self> {
        const AT_PAGESZ: c_ulong = 6;
        const AT_CLKTCK: c_ulong = 17;
        // SAFETY: these Linux auxiliary vector entries are integers, not pointers.
        let (page_bytes, ticks) = unsafe { (getauxval(AT_PAGESZ), getauxval(AT_CLKTCK)) };
        if page_bytes == 0 || ticks == 0 {
            return Err(SampleError::InvalidData("Sayfa boyutu veya saat frekansı eksik"));
        }
        let current = current.or_else(|| errors.optional(None, "/proc/stat", CpuTotal::read()));
        let cpu_delta = current
            .as_ref()
            .zip(previous.as_ref())
            .filter(|(new, old)| new.cpus == old.cpus)
            .and_then(|(new, old)| {
                let ticks = new.ticks.checked_sub(old.ticks)?;
                (ticks > 0).then_some(CpuTotal {
                    ticks,
                    cpus: new.cpus,
                })
            });
        *previous = current;
        Ok(Self {
            page_bytes: page_bytes as u64,
            ticks_per_second: ticks as f64,
            uptime_seconds: errors.optional(None, "/proc/uptime", read_uptime()),
            ram_bytes: ram_bytes.or_else(|| errors.optional(None, "/proc/meminfo", read_ram())),
            cpu_delta,
        })
    }
}

fn read_uptime() -> Sample<f64> {
    fs::read_to_string("/proc/uptime")?
        .split_ascii_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|t| t.is_finite() && *t >= 0.0)
        .ok_or(SampleError::InvalidData("/proc/uptime verisi geçersiz"))
}

fn read_ram() -> Sample<u64> {
    fs::read_to_string("/proc/meminfo")?
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|s| s.trim().strip_suffix(" kB"))
        .and_then(|s| s.trim().parse::<u64>().ok())
        .and_then(|n| n.checked_mul(1024))
        .filter(|&n| n > 0)
        .ok_or(SampleError::InvalidData("MemTotal geçersiz"))
}

unsafe extern "C" {
    fn getauxval(kind: c_ulong) -> c_ulong;
    fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn syscall(number: c_long, ...) -> c_long;
}

/// All lookups stay relative to the same `/proc/<pid>` directory. The kernel
/// will not redirect this descriptor to a new process after PID reuse.
fn open_field(dir: &File, name: &CStr) -> io::Result<File> {
    let cloexec = if cfg!(any(target_arch = "sparc", target_arch = "sparc64")) {
        0x400000
    } else {
        0x80000
    };
    // SAFETY: live directory fd and NUL-terminated name. O_RDONLY | O_CLOEXEC
    // never creates a file, so openat does not take a mode argument.
    let fd = unsafe { openat(dir.as_raw_fd(), name.as_ptr(), cloexec) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful openat returned a new descriptor owned by this call.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// stat, statm and io fit in one procfs record. Only the prefix containing
/// Uid is needed for status. Parsers validate the fields they consume.
fn read_field<'a>(dir: &File, name: &CStr, buffer: &'a mut [u8]) -> io::Result<&'a [u8]> {
    let mut file = open_field(dir, name)?;
    let n = file.read(buffer)?;
    Ok(&buffer[..n])
}

const ESRCH: i32 = 3;

fn vanished(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(ESRCH)
}

struct ProcessFiles<'a> {
    dir: File,
    pid: u32,
    buffer: &'a mut [u8],
    errors: &'a mut Errors,
    gone: bool,
}

impl ProcessFiles<'_> {
    fn read<T>(
        &mut self,
        field: &'static str,
        read: impl FnOnce(&File, &mut [u8]) -> Sample<T>,
    ) -> Option<T> {
        if self.gone {
            return None;
        }
        let result = read(&self.dir, self.buffer);
        if let Err(SampleError::Read(error)) = &result {
            // ENOENT alone is ambiguous: e.g. a kernel can lack task I/O
            // accounting. Probe only this exceptional path, on the same fd.
            self.gone = error.raw_os_error() == Some(ESRCH)
                || (error.kind() == io::ErrorKind::NotFound
                    && open_field(&self.dir, c"stat").is_err_and(|e| vanished(&e)));
            if self.gone {
                return None;
            }
        }
        self.errors.optional(Some(self.pid), field, result)
    }
}

struct Stat<'a> {
    id: ProcessId,
    directory_uid: u32,
    name: &'a [u8],
    state: char,
    ppid: u32,
    cpu_ticks: u64,
    priority: i32,
    nice: i32,
    threads: u32,
    virtual_memory_bytes: u64,
    rss_pages: Option<u64>,
}

fn open_process<'a>(path: &str, pid: u32, buffer: &'a mut [u8]) -> io::Result<(File, Stat<'a>)> {
    let dir = File::open(path)?;
    let metadata = dir.metadata()?;
    let data = read_field(&dir, c"stat", buffer)?;
    let stat = parse_stat(data, pid, metadata.ino(), metadata.uid())
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok((dir, stat))
}

fn parse_stat(data: &[u8], pid: u32, inode: u64, directory_uid: u32) -> Option<Stat<'_>> {
    // comm can contain spaces, newlines, closing parentheses and non-UTF-8 bytes.
    let open = data.iter().position(|&b| b == b'(')?;
    let close = data.iter().rposition(|&b| b == b')')?;
    if str::from_utf8(&data[..open]).ok()?.trim().parse::<u32>().ok()? != pid {
        return None;
    }
    let name = data.get(open + 1..close)?;
    let mut fields = str::from_utf8(&data[close + 1..])
        .ok()?
        .split_ascii_whitespace();
    let state = fields.next()?.chars().next()?; // 3
    let ppid = fields.next()?.parse().ok()?; // 4
    let user = fields.nth(9)?.parse::<u64>().ok()?; // 14
    let system = fields.next()?.parse().ok()?; // 15
    let priority = fields.nth(2)?.parse().ok()?; // 18, skip children's CPU time
    let nice = fields.next()?.parse().ok()?; // 19
    let threads = fields.next()?.parse().ok()?; // 20
    let start_time_ticks = fields.nth(1)?.parse().ok()?; // 22
    let virtual_memory_bytes = fields.next()?.parse().ok()?; // 23, already bytes
    let rss_pages = fields.next()?.parse().ok(); // 24, negative/invalid uses statm
    Some(Stat {
        id: ProcessId {
            pid,
            start_time_ticks,
            proc_inode: inode,
        },
        directory_uid,
        name,
        state,
        ppid,
        cpu_ticks: user.checked_add(system)?,
        priority,
        nice,
        threads,
        virtual_memory_bytes,
        rss_pages,
    })
}

fn read_statm(dir: &File, buffer: &mut [u8], page_bytes: u64) -> Sample<u64> {
    str::from_utf8(read_field(dir, c"statm", buffer)?)
        .ok()
        .and_then(|s| s.split_ascii_whitespace().nth(1))
        .and_then(|s| s.parse::<u64>().ok())
        .and_then(|n| n.checked_mul(page_bytes))
        .ok_or(SampleError::InvalidData("statm RSS geçersiz"))
}

fn read_uid(dir: &File, buffer: &mut [u8]) -> Sample<u32> {
    read_field(dir, c"status", buffer)?
        .split(|&b| b == b'\n')
        .find_map(|line| line.strip_prefix(b"Uid:"))
        .and_then(|line| str::from_utf8(line).ok())
        .and_then(|s| s.split_ascii_whitespace().next())
        .and_then(|s| s.parse().ok())
        .ok_or(SampleError::InvalidData("status UID geçersiz"))
}

#[derive(Default)]
struct Users {
    version: Option<(u64, SystemTime)>,
    names: HashMap<u32, Arc<str>>,
}

impl Users {
    fn refresh(&mut self) -> Sample<()> {
        let metadata = fs::metadata("/etc/passwd")?;
        let version = (metadata.ino(), metadata.modified()?);
        if self.version == Some(version) {
            return Ok(());
        }
        // Local accounts only. NSS lookups could block the shared sampler on a network service.
        let passwd = fs::read("/etc/passwd")?;
        self.names.clear();
        for line in passwd.split(|&b| b == b'\n') {
            let mut fields = line.split(|&b| b == b':');
            let (Some(name), Some(uid)) = (fields.next(), fields.nth(1)) else {
                continue;
            };
            if let Some(uid) = str::from_utf8(uid).ok().and_then(|s| s.parse::<u32>().ok()) {
                self.names
                    .entry(uid)
                    .or_insert_with(|| String::from_utf8_lossy(name).into());
            }
        }
        self.version = Some(version);
        Ok(())
    }
}

struct CachedProcess {
    id: ProcessId,
    seen: bool,
    name: Arc<str>,
    directory_uid: u32,
    uid: Option<u32>,
    command: Option<Arc<str>>,
    command_truncated: bool,
    metadata_at: Option<Instant>,
    cpu_ticks: Option<u64>,
    io: Option<(Instant, IoCounters)>,
    io_failure: Option<(Instant, i32)>,
}

impl CachedProcess {
    fn new(stat: &Stat<'_>) -> Self {
        Self {
            id: stat.id,
            seen: false,
            name: String::from_utf8_lossy(stat.name).into(),
            directory_uid: stat.directory_uid,
            uid: None,
            command: None,
            command_truncated: false,
            metadata_at: None,
            cpu_ticks: None,
            io: None,
            io_failure: None,
        }
    }

    fn refresh_metadata(
        &mut self,
        files: &mut ProcessFiles<'_>,
        stat: &Stat<'_>,
        now: Instant,
        command_buffer: &mut Vec<u8>,
    ) {
        let new_name = (self.name.as_bytes() != stat.name)
            .then(|| String::from_utf8_lossy(stat.name))
            .filter(|name| name.as_bytes() != self.name.as_bytes());
        // A changed directory owner hints at a credential change. Read the
        // actual real UID from status, since procfs can report root as owner.
        let changed = new_name.is_some() || self.directory_uid != stat.directory_uid;
        if changed {
            if let Some(name) = new_name {
                self.name = name.into();
            }
            self.directory_uid = stat.directory_uid;
            self.io_failure = None;
        }
        let exited = matches!(stat.state, 'Z' | 'X' | 'x');
        if exited {
            self.command = None;
            self.command_truncated = false;
        }
        // exec can preserve comm, and a process can rewrite argv. Stagger
        // re-reads so long-lived processes do not all refresh in one round.
        let interval = Duration::from_secs(20 + u64::from(self.id.pid % 11));
        if !changed && self.metadata_at.is_some_and(|last| now.duration_since(last) < interval) {
            return;
        }
        self.metadata_at = Some(now);
        self.uid = files.read("status", read_uid);
        if exited {
            return;
        }
        self.command_truncated = false;
        let command = files.read("cmdline", |dir, _| self.read_command(dir, command_buffer));
        if command.is_none() {
            self.command = None;
        }
    }

    fn read_command(&mut self, dir: &File, buffer: &mut Vec<u8>) -> Sample<()> {
        buffer.clear();
        open_field(dir, c"cmdline")?
            .take(COMMAND_LIMIT as u64 + 1)
            .read_to_end(buffer)?;
        self.command_truncated = buffer.len() > COMMAND_LIMIT;
        buffer.truncate(COMMAND_LIMIT);
        if buffer.last() == Some(&0) {
            buffer.pop();
        }
        for b in buffer.iter_mut() {
            if *b == 0 {
                *b = b' ';
            }
        }
        let command = String::from_utf8_lossy(buffer);
        if self.command.as_deref() != Some(command.as_ref()) {
            self.command = Some(command.into());
        }
        Ok(())
    }

    fn read_io(&mut self, files: &mut ProcessFiles<'_>, now: Instant) -> Option<ProcessIo> {
        // Keep the reason visible during backoff without reopening restricted
        // files. A change of credentials or comm invalidates the backoff.
        if let Some((_, code)) = self
            .io_failure
            .filter(|(at, _)| now.duration_since(*at) < Duration::from_secs(10))
        {
            let error = io::Error::from_raw_os_error(code);
            files.errors.record(Some(self.id.pid), "io", error.into());
            return None;
        }
        let current = files.read("io", |dir, buffer| {
            let result = IoCounters::read(dir, buffer);
            self.io_failure = result.as_ref().err().and_then(|error| {
                let SampleError::Read(e) = error else { return None };
                match e.kind() {
                    io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => {
                        Some((now, e.raw_os_error()?))
                    }
                    _ => None,
                }
            });
            result
        })?;
        let previous = self.io.replace((now, current));
        let rate = |value: u64, old: u64, at: Instant| {
            let elapsed = now.checked_duration_since(at)?.as_secs_f64();
            let delta = value.checked_sub(old)?;
            (elapsed > 0.0).then(|| delta as f64 / elapsed)
        };
        Some(ProcessIo {
            read_bytes: current.read,
            write_bytes: current.write,
            read_bytes_per_second: previous.and_then(|(at, old)| rate(current.read, old.read, at)),
            write_bytes_per_second: previous.and_then(|(at, old)| rate(current.write, old.write, at)),
        })
    }
}

#[derive(Clone, Copy)]
struct IoCounters {
    read: u64,
    write: u64,
}

impl IoCounters {
    fn read(dir: &File, buffer: &mut [u8]) -> Sample<Self> {
        const INVALID: SampleError = SampleError::InvalidData("Süreç G/Ç sayaçları geçersiz");
        let bytes = read_field(dir, c"io", buffer)?;
        let mut read = None;
        let mut write = None;
        for line in str::from_utf8(bytes).map_err(|_| INVALID)?.lines() {
            if let Some(value) = line.strip_prefix("read_bytes:") {
                read = value.trim().parse().ok();
            } else if let Some(value) = line.strip_prefix("write_bytes:") {
                write = value.trim().parse().ok();
            }
            if read.is_some() && write.is_some() {
                break;
            }
        }
        Ok(Self {
            read: read.ok_or(INVALID)?,
            write: write.ok_or(INVALID)?,
        })
    }
}

impl UserProcessAction {
    /// Execute one request on a worker, outside the UI and sampling paths.
    /// PermissionDenied is definitive. Never escalate, retry or fall back to kill(pid).
    pub fn execute(self) -> io::Result<()> {
        let (target, signal) = self.into_parts();
        if target.pid == 0 || target.pid > i32::MAX as u32 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut buffer = [0; 4096];
        let path = format!("{PROC_ROOT}{}", target.pid);
        let (dir, current) = open_process(&path, target.pid, &mut buffer).map_err(action_error)?;
        if current.id != target || matches!(current.state, 'Z' | 'X' | 'x') {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Seçilen süreç artık yok"));
        }
        send_signal(&dir, signal).map_err(action_error)
    }
}

fn action_error(error: io::Error) -> io::Error {
    if vanished(&error) {
        io::Error::new(io::ErrorKind::NotFound, error)
    } else {
        error
    }
}

fn send_signal(dir: &File, signal: ProcessSignal) -> io::Result<()> {
    if !cfg!(target_os = "linux") {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // Linux UAPI syscall and signal numbers. MIPS has its own syscall base,
    // and the x32 ABI tags the syscall number.
    let (number, stop, cont): (c_long, c_int, c_int) =
        if cfg!(any(target_arch = "mips", target_arch = "mips32r6")) {
            (4424, 23, 25)
        } else if cfg!(any(target_arch = "mips64", target_arch = "mips64r6")) {
            (5424, 23, 25)
        } else if cfg!(any(target_arch = "sparc", target_arch = "sparc64")) {
            (424, 17, 19)
        } else if cfg!(all(target_arch = "x86_64", target_pointer_width = "32")) {
            (0x40000000 | 424, 19, 18)
        } else {
            (424, 19, 18)
        };
    let sig = match signal {
        ProcessSignal::Terminate => 15,  // SIGTERM
        ProcessSignal::Kill => 9,        // SIGKILL
        ProcessSignal::Stop => stop,     // SIGSTOP
        ProcessSignal::Continue => cont, // SIGCONT
    };

    // SAFETY: pidfd_send_signal accepts the same open /proc/<pid> directory
    // used to verify identity. NULL siginfo and zero flags target that process
    // alone. If it exited after verification the fd cannot target its successor.
    let result = unsafe {
        syscall(
            number,
            dir.as_raw_fd(),
            sig,
            std::ptr::null::<std::ffi::c_void>(),
            0_u32,
        )
    };
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
