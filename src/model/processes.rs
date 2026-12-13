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
            Self::AverageCpu => {
                optional(x.cpu_average_percent, y.cpu_average_percent, descending)
            }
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

    /// Depth-first forest over the supplied search/sort results, preserving sibling order.
    /// A missing, filtered-out or reused parent leaves its children at the root.
    pub fn tree(&self, rows: &[ProcessTreeRow]) -> Vec<ProcessTreeRow> {
        let process = |i: usize| &self.entries[rows[i].index];
        let by_pid: HashMap<_, _> = (0..rows.len()).map(|i| (process(i).id.pid, i)).collect();
        let mut children = vec![None; rows.len()];
        let mut next = vec![None; rows.len()];
        let mut stack = Vec::new();
        for i in (0..rows.len()).rev() {
            let p = process(i);
            match by_pid.get(&p.ppid) {
                Some(&parent)
                    if parent != i && process(parent).id.start_time_ticks <= p.id.start_time_ticks =>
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
                tree.push(ProcessTreeRow { index: rows[i].index, depth });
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
