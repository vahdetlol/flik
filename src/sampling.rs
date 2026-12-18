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
        let latest = Arc::new(Mutex::new(None::<Pending>));
        let slot = Arc::clone(&latest);
        let display_active = Arc::new(AtomicBool::new(true));
        let active = Arc::clone(&display_active);
        let (configure, changes) = mpsc::channel::<Config>();

        thread::Builder::new()
            .name("flik-sampler".into())
            .spawn_scoped(scope, move || {
                let mut collectors = Collectors::default();
                let mut timeline = Timeline::default();
                let mut config = config;
                // Publish gauges immediately. Take one short interval for rates
                // before switching to the configured cadence (up to 10 seconds).
                let mut interval = config.refresh_interval.min(Duration::from_millis(250));

                'sampling: loop {
                    let snapshot = collectors.sample(Instant::now());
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
                    let mut wait = interval.checked_sub(sampled_at.elapsed()).unwrap_or(interval);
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
        let history = pending.history.into_history(displayed.take().map(|u| u.history));
        *displayed = Some(Update { snapshot: pending.snapshot, history });
        true
    }
}
