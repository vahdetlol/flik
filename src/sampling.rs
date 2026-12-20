use crate::model::processes::UserProcessAction;
use crate::{
    collectors::Collectors,
    config::Config,
    history::{Batch, History, Timeline},
    model::Snapshot,
};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub struct Update {
    pub snapshot: Snapshot,
    pub history: History,
}

struct Pending {
    snapshot: Snapshot,
    history: Batch,
}

pub struct Sampler {
    pub alert_error: Arc<Mutex<Option<String>>>,
    latest: Arc<Mutex<Option<Pending>>>,
    display_active: Arc<AtomicBool>,
    actions: mpsc::Sender<UserProcessAction>,
    results: mpsc::Receiver<io::Result<()>>,
    // Dropping the only sender interrupts the worker's timed wait.
    configure: mpsc::Sender<Config>,
}

impl Sampler {
    pub fn start<'scope>(
        scope: &'scope thread::Scope<'scope, '_>,
        config: Config,
        notify: impl Fn() + Clone + Send + 'scope,
    ) -> io::Result<Self> {
        config.validate()?;
        // Process actions must not stall sampling or wait behind a device probe.
        let (actions, requests) = mpsc::channel::<UserProcessAction>();
        let (reply, results) = mpsc::channel();
        let wake = notify.clone();
        thread::Builder::new()
            .name("flik-actions".into())
            .spawn_scoped(scope, move || {
                for action in requests {
                    if reply.send(action.execute()).is_err() {
                        break;
                    }
                    wake();
                }
            })?;
        let (alerts, messages) = mpsc::sync_channel::<String>(4);
        let alert_error = Arc::new(Mutex::new(None));
        let errors = alert_error.clone();
        thread::Builder::new()
            .name("flik-notifications".into())
            .spawn_scoped(scope, move || {
                for message in messages {
                    let result = std::process::Command::new("timeout")
                        .args(["5", "notify-send", "-a", "Flik", "Flik", &message])
                        .output();
                    *errors.lock().unwrap() = match result {
                        Ok(out) if out.status.success() => None,
                        Ok(out) => Some(format!(
                            "notify-send · {} {}",
                            out.status,
                            String::from_utf8_lossy(&out.stderr)
                        )),
                        Err(e) => Some(e.to_string()),
                    };
                }
            })?;
        let latest = Arc::new(Mutex::new(None::<Pending>));
        let slot = Arc::clone(&latest);
        let display_active = Arc::new(AtomicBool::new(true));
        let active = Arc::clone(&display_active);
        let (configure, changes) = mpsc::channel::<Config>();

        thread::Builder::new()
            .name("flik-sampler".into())
            .spawn_scoped(scope, move || {
                let mut alarms = Alarms::default();
                let mut collectors = Collectors::default();
                let mut timeline = Timeline::default();
                let mut config = config;
                // Publish gauges immediately. Take one short interval for rates
                // before switching to the configured cadence (up to 10 seconds).
                let mut interval = config.refresh_interval.min(Duration::from_millis(250));

                'sampling: loop {
                    let snapshot = collectors.sample(Instant::now());
                    alarms.check(&snapshot, config, &alerts);
                    let sampled_at = snapshot.sampled_at;
                    let mut history = timeline.record(&snapshot, config);
                    let mut guard = slot.lock().unwrap();
                    if let Some(old) = guard.take() {
                        // Only this thread publishes. Keep eviction, allocation and
                        // dropping a potentially large process table outside the lock.
                        drop(guard);
                        history.include_unread(old.history);
                        drop(old.snapshot);
                        guard = slot.lock().unwrap();
                    }
                    *guard = Some(Pending { snapshot, history });
                    drop(guard);
                    if active.load(Ordering::Acquire) {
                        notify();
                    }

                    // Skip missed ticks instead of running a burst of catch-up samples.
                    let mut wait = interval
                        .checked_sub(sampled_at.elapsed())
                        .unwrap_or(interval);
                    loop {
                        match changes.recv_timeout(wait) {
                            Err(mpsc::RecvTimeoutError::Disconnected) => break 'sampling,
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Ok(next) => {
                                config = changes.try_iter().last().unwrap_or(next);
                                wait = config.refresh_interval;
                            }
                        }
                    }
                    interval = config.refresh_interval;
                }
            })?;

        Ok(Self {
            alert_error,
            latest,
            display_active,
            actions,
            results,
            configure,
        })
    }

    pub fn set_display_active(&self, active: bool) {
        self.display_active.store(active, Ordering::Release);
    }

    pub fn configure(&self, config: Config) {
        let _ = self.configure.send(config);
    }

    pub fn submit(&self, action: UserProcessAction) -> io::Result<()> {
        self.actions
            .send(action)
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    pub fn action_result(&self) -> Option<io::Result<()>> {
        match self.results.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }

    pub fn try_update(&self, displayed: &mut Option<Update>) -> bool {
        let Some(pending) = self.latest.try_lock().ok().and_then(|mut slot| slot.take()) else {
            return false;
        };
        let history = pending
            .history
            .into_history(displayed.take().map(|u| u.history));
        *displayed = Some(Update {
            snapshot: pending.snapshot,
            history,
        });
        true
    }
}

#[derive(Default)]
struct Alarms {
    active: [bool; 3],
    limits: [u8; 3],
    last: [Option<Instant>; 3],
}

impl Alarms {
    fn check(&mut self, s: &Snapshot, config: Config, alerts: &mpsc::SyncSender<String>) {
        if config.thresholds == [0; 3] {
            self.active = [false; 3];
            return;
        }
        let values = [
            s.cpu.as_ref().ok().and_then(|c| c.usage_percent),
            s.memory.as_ref().ok().map(|m| m.usage_percent()),
            s.gpu.as_ref().ok().and_then(|g| {
                g.devices
                    .iter()
                    .filter_map(|d| d.metrics.activity.usage_percent)
                    .reduce(f32::max)
            }),
        ];
        let mut lines = Vec::new();
        for (i, value) in values.into_iter().enumerate() {
            let limit = config.thresholds[i];
            if limit != self.limits[i] {
                self.active[i] = false;
                self.limits[i] = limit;
                self.last[i] = None;
            }
            let Some(value) = value else { continue };
            if limit == 0 || value < f32::from(limit) {
                self.active[i] = false;
            } else if !self.active[i]
                && self.last[i].is_none_or(|t| t.elapsed() >= Duration::from_secs(60))
            {
                self.active[i] = true;
                self.last[i] = Some(s.sampled_at);
                let name = ["CPU", "RAM", "GPU"][i];
                let label = if config.turkish { "eşik" } else { "threshold" };
                lines.push(format!("{name}  {value:.1}%  ({label} {limit}%)"));
            }
        }
        if !lines.is_empty() {
            let _ = alerts.try_send(lines.join("\n"));
        }
    }
}
