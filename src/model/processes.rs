use super::SampleError;
use std::{cmp::Ordering, collections::HashMap, sync::Arc, time::Duration};

/// One snapshot. Filtering, sorting and tree construction are opt-in.
pub struct Processes {
    pub entries: Vec<Process>,
    /// Repeated failures (e.g. restricted `/proc/<pid>/io`) are grouped by source and error.
    pub errors: Vec<ProcessReadError>,
}

pub struct ProcessReadError {
    pub source: &'static str,
    pub first_pid: Option<u32>,
    pub error: SampleError,
    pub count: usize,
}

/// Use the entire identity for selections that survive a refresh.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProcessId {
    pub pid: u32,
    /// Field 22 of `/proc/<pid>/stat`, in clock ticks since boot.
    pub start_time_ticks: u64,
    /// An additional guard against PID reuse within one clock tick.
    pub(crate) proc_inode: u64,
}

pub struct Process {
    pub id: ProcessId,
    pub ppid: u32,
    pub name: Arc<str>,
    /// Space-separated arguments, limited to the first 8 KiB of cmdline.
    /// An empty command line is valid for kernel threads.
    pub command_line: Option<Arc<str>>,
    pub command_line_truncated: bool,
    /// Real UID, available even when the local account name cannot be resolved.
    pub uid: Option<u32>,
    pub user: Option<Arc<str>>,
    /// 100% is one logical CPU. Interval values need two comparable readings.
    pub cpu_percent: Option<f32>,
    /// Sum of reported utilization across GPUs, where 100% is one device.
    pub gpu_percent: Option<f32>,
    /// Share of all logical CPUs together, in the range 0..=100.
    pub cpu_total_percent: Option<f32>,
    /// Average since process start, on the same scale as cpu_percent.
    pub cpu_average_percent: Option<f32>,
    pub rss_bytes: Option<u64>,
    /// Resident memory as a percentage of MemTotal.
    pub ram_percent: Option<f32>,
    pub virtual_memory_bytes: u64,
    pub threads: u32,
    /// Linux state code, including distinct 'T' (stopped) and 't' (tracing stop).
    pub state: char,
    pub nice: i32,
    pub priority: i32,
    pub uptime: Option<Duration>,
    pub io: Option<ProcessIo>,
}

/// Storage I/O counters, excluding the separate rchar/wchar syscall counters.
pub struct ProcessIo {
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub read_bytes_per_second: Option<f64>,
    pub write_bytes_per_second: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessSignal {
    Terminate,
    Kill,
    Stop,
    Continue,
}

/// One explicit user request. Constructing or dropping it has no side effects.
/// Move it to a worker for execution, without looking up the selection again.
#[must_use]
pub struct UserProcessAction {
    target: ProcessId,
    signal: ProcessSignal,
}

impl Process {
    pub fn user_action(&self, signal: ProcessSignal) -> UserProcessAction {
        UserProcessAction {
            target: self.id,
            signal,
        }
    }
}

impl UserProcessAction {
    pub(crate) fn into_parts(self) -> (ProcessId, ProcessSignal) {
        (self.target, self.signal)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessSort {
    Pid,
    ParentPid,
    Name,
    CommandLine,
    User,
    Uid,
    Cpu,
    Gpu,
    AverageCpu,
    Rss,
    VirtualMemory,
    Threads,
    State,
    Nice,
    Priority,
    Uptime,
    ReadBytes,
    WriteBytes,
    ReadRate,
    WriteRate,
}

impl ProcessSort {
    /// Missing values stay last in either direction. PID breaks ties.
    pub fn compare(self, a: &Process, b: &Process, descending: bool) -> Ordering {
        let (x, y) = if descending { (b, a) } else { (a, b) };
        let order = match self {
            Self::Pid => x.id.pid.cmp(&y.id.pid),
            Self::ParentPid => x.ppid.cmp(&y.ppid),
            Self::Name => x.name.cmp(&y.name),
            Self::CommandLine => optional(
                x.command_line.as_deref(),
                y.command_line.as_deref(),
                descending,
            ),
            Self::User => optional(x.user.as_deref(), y.user.as_deref(), descending),
            Self::Uid => optional(x.uid, y.uid, descending),
            Self::Cpu => optional(x.cpu_percent, y.cpu_percent, descending),
            Self::Gpu => optional(x.gpu_percent, y.gpu_percent, descending),
            Self::AverageCpu => optional(x.cpu_average_percent, y.cpu_average_percent, descending),
            Self::Rss => optional(x.rss_bytes, y.rss_bytes, descending),
            Self::VirtualMemory => x.virtual_memory_bytes.cmp(&y.virtual_memory_bytes),
            Self::Threads => x.threads.cmp(&y.threads),
            Self::State => x.state.cmp(&y.state),
            Self::Nice => x.nice.cmp(&y.nice),
            Self::Priority => x.priority.cmp(&y.priority),
            Self::Uptime => optional(x.uptime, y.uptime, descending),
            Self::ReadBytes => optional(
                x.io.as_ref().map(|io| io.read_bytes),
                y.io.as_ref().map(|io| io.read_bytes),
                descending,
            ),
            Self::WriteBytes => optional(
                x.io.as_ref().map(|io| io.write_bytes),
                y.io.as_ref().map(|io| io.write_bytes),
                descending,
            ),
            Self::ReadRate => optional(
                x.io.as_ref().and_then(|io| io.read_bytes_per_second),
                y.io.as_ref().and_then(|io| io.read_bytes_per_second),
                descending,
            ),
            Self::WriteRate => optional(
                x.io.as_ref().and_then(|io| io.write_bytes_per_second),
                y.io.as_ref().and_then(|io| io.write_bytes_per_second),
                descending,
            ),
        };
        order.then_with(|| a.id.pid.cmp(&b.id.pid))
    }
}

fn optional<T: PartialOrd>(x: Option<T>, y: Option<T>, reversed: bool) -> Ordering {
    match (x, y) {
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        (a, b) if reversed => a.is_some().cmp(&b.is_some()),
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

#[derive(Clone, Copy)]
pub struct ProcessUsage {
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
    pub rss: Option<u64>,
    pub threads: u64,
    pub read: Option<f64>,
    pub write: Option<f64>,
}

impl ProcessUsage {
    pub fn from_process(p: &Process) -> Self {
        Self {
            cpu: p.cpu_percent,
            gpu: p.gpu_percent,
            rss: p.rss_bytes,
            threads: u64::from(p.threads),
            read: p.io.as_ref().and_then(|io| io.read_bytes_per_second),
            write: p.io.as_ref().and_then(|io| io.write_bytes_per_second),
        }
    }

    // Sum available readings, keeping a completely unknown metric unavailable.
    pub fn include(&mut self, other: Self) {
        fn add<T: Copy>(a: Option<T>, b: Option<T>, sum: impl FnOnce(T, T) -> T) -> Option<T> {
            match (a, b) {
                (Some(x), Some(y)) => Some(sum(x, y)),
                _ => a.or(b),
            }
        }
        self.cpu = add(self.cpu, other.cpu, |x, y| x + y);
        self.gpu = add(self.gpu, other.gpu, |x, y| x + y);
        self.rss = add(self.rss, other.rss, u64::saturating_add);
        self.threads += other.threads;
        self.read = add(self.read, other.read, |x, y| x + y);
        self.write = add(self.write, other.write, |x, y| x + y);
    }
}

impl ProcessSort {
    pub fn compare_usage(
        self,
        a: (&Process, ProcessUsage),
        b: (&Process, ProcessUsage),
        descending: bool,
    ) -> Ordering {
        let (x, y) = if descending { (b.1, a.1) } else { (a.1, b.1) };
        let order = match self {
            Self::Cpu => optional(x.cpu, y.cpu, descending),
            Self::Gpu => optional(x.gpu, y.gpu, descending),
            Self::Rss => optional(x.rss, y.rss, descending),
            Self::Threads => x.threads.cmp(&y.threads),
            Self::ReadRate => optional(x.read, y.read, descending),
            Self::WriteRate => optional(x.write, y.write, descending),
            _ => return self.compare(a.0, b.0, descending),
        };
        order.then_with(|| a.0.id.pid.cmp(&b.0.id.pid))
    }
}

/// Index into one snapshot. Only ProcessId is valid across refreshes.
pub struct ProcessTreeRow {
    pub index: usize,
    pub depth: usize,
}

impl Processes {
    /// Exact PID, PPID or UID, or a substring of name, command or user.
    /// ASCII case folding avoids allocating lowercase copies of every command.
    pub fn search(&self, query: &str) -> impl Iterator<Item = (usize, &Process)> {
        let query = query.trim();
        let number = query.parse::<u32>().ok();
        let contains = move |text: &str| {
            text.as_bytes()
                .windows(query.len())
                .any(|s| s.eq_ignore_ascii_case(query.as_bytes()))
        };
        self.entries.iter().enumerate().filter(move |(_, p)| {
            query.is_empty()
                || number.is_some_and(|n| n == p.id.pid || n == p.ppid || Some(n) == p.uid)
                || contains(&p.name)
                || p.user.as_deref().is_some_and(contains)
                || p.command_line.as_deref().is_some_and(contains)
        })
    }

    /// Traverse the whole snapshot before filtering so totals include hidden children.
    pub fn tree(&self) -> Vec<ProcessTreeRow> {
        let rows = &self.entries;
        let process = |i: usize| &rows[i];
        let by_pid: HashMap<_, _> = (0..rows.len()).map(|i| (process(i).id.pid, i)).collect();
        let mut children = vec![None; rows.len()];
        let mut next = vec![None; rows.len()];
        let mut stack = Vec::new();
        for i in (0..rows.len()).rev() {
            let p = process(i);
            match by_pid.get(&p.ppid) {
                Some(&parent)
                    if parent != i
                        && process(parent).id.start_time_ticks <= p.id.start_time_ticks
                        && process(parent).uid == p.uid
                        && !is_launcher(process(parent)) =>
                {
                    next[i] = children[parent].replace(i);
                }
                _ => stack.push((i, 0)),
            }
        }

        let mut tree = Vec::with_capacity(rows.len());
        let mut visited = vec![false; rows.len()];
        // Drain normal roots first. A cycle in a changing /proc must neither hide
        // a component nor cause unbounded recursion on a deep process chain.
        let mut remaining = 0;
        while tree.len() < rows.len() {
            if stack.is_empty() {
                while visited[remaining] {
                    remaining += 1;
                }
                stack.push((remaining, 0));
            }
            while let Some((i, depth)) = stack.pop() {
                if std::mem::replace(&mut visited[i], true) {
                    continue;
                }
                tree.push(ProcessTreeRow { index: i, depth });
                if let Some(sibling) = next[i] {
                    stack.push((sibling, depth));
                }
                if let Some(child) = children[i] {
                    stack.push((child, depth + 1));
                }
            }
        }
        tree
    }
}

// Direct children of service managers and desktop launchers are separate apps.
fn is_launcher(p: &Process) -> bool {
    p.id.pid == 1
        || matches!(
            p.name.as_ref(),
            "systemd"
                | "init"
                | "gnome-shell"
                | "gnome-session-b"
                | "plasmashell"
                | "klauncher"
                | "kdeinit5"
                | "xfce4-session"
                | "xfce4-panel"
                | "cinnamon"
                | "mate-panel"
                | "sway"
                | "Hyprland"
                | "i3"
        )
}
