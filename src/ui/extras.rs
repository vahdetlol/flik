use super::i18n::tr;
use super::{components::*, navigation::Page, theme::*};
use crate::{collectors::extra, config::Preferences, sampling::Update};
use egui::Ui;
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

struct Probe<T> {
    value: Option<Arc<T>>,
    task: Option<thread::JoinHandle<Result<T, String>>>,
    next: Instant,
    error: Option<String>,
}

impl<T> Default for Probe<T> {
    fn default() -> Self {
        Self {
            value: None,
            task: None,
            next: Instant::now(),
            error: None,
        }
    }
}

impl<T: Send + Sync + 'static> Probe<T> {
    fn poll(
        &mut self,
        ui: &mut Ui,
        paused: bool,
        delay: Duration,
        read: impl FnOnce(Option<Arc<T>>) -> Result<T, String> + Send + 'static,
    ) -> Option<&T> {
        if !paused {
            if self.task.as_ref().is_some_and(|t| t.is_finished()) {
                match self
                    .task
                    .take()
                    .unwrap()
                    .join()
                    .unwrap_or_else(|_| Err("Worker stopped".into()))
                {
                    Ok(data) => {
                        self.value = Some(Arc::new(data));
                        self.error = None;
                    }
                    Err(e) => {
                        self.value = None;
                        self.error = Some(e);
                    }
                }
                self.next = Instant::now() + delay;
            }
            if self.task.is_none() && Instant::now() >= self.next {
                let last = self.value.clone();
                self.task = Some(thread::spawn(move || read(last)));
            }
            ui.ctx().request_repaint_after(if self.task.is_some() {
                Duration::from_millis(120)
            } else {
                self.next.saturating_duration_since(Instant::now())
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(palette().warning, error);
        } else if self.value.is_none() && !paused {
            loading(ui, tr("Waiting for the first sample…"));
        }
        self.value.as_deref()
    }
}

#[derive(Default)]
pub struct Extras {
    pub fonts: super::fonts::Fonts,
    pub tray_error: Option<String>,
    pub startup: Option<Result<bool, String>>,
    pub export: Option<Result<String, String>>,
    pub folder: Option<String>,
    system: Probe<extra::System>,
    tcp: Probe<extra::Tcp>,
    containers: Probe<Vec<[String; 6]>>,
    podman: bool,
}

impl Extras {
    pub fn system(&mut self, ui: &mut Ui, latest: Option<&Update>, paused: bool) {
        heading(ui, Page::System, std::env::consts::ARCH, "");
        if let Some(s) = self
            .system
            .poll(ui, paused, Duration::from_secs(5), |_| Ok(extra::system()))
        {
            metric(ui, tr("Operating system"), &s.os);
            metric(ui, tr("Host"), &s.host);
            metric(ui, tr("Kernel"), &s.kernel);
            if !s.model.is_empty() {
                metric(ui, "Model", &s.model);
            }
            metric(
                ui,
                tr("Uptime"),
                format!(
                    "{}d {:02}h {:02}m",
                    s.uptime / 86400,
                    s.uptime / 3600 % 24,
                    s.uptime / 60 % 60
                ),
            );
            if let Some(u) = latest {
                let snap = &u.snapshot;
                if let Ok(c) = &snap.cpu {
                    metric(ui, "CPU", c.model_name.as_deref().unwrap_or(MISSING));
                    metric(ui, tr("Logical CPUs"), c.logical_core_count().to_string());
                }
                if let Ok(m) = &snap.memory {
                    metric(ui, tr("Physical memory"), bytes(m.total_bytes));
                }
                if let Ok(g) = &snap.gpu {
                    for d in &g.devices {
                        metric(ui, "GPU", &d.name);
                    }
                }
            }
            section(ui, tr("Battery and power"));
            if s.batteries.is_empty() {
                note(ui, tr("No system battery detected."));
            }
            for b in &s.batteries {
                usage(ui, &b.name, b.percent, palette().accent);
                metric(ui, tr("State"), tr(&b.status));
                metric(ui, tr("Power"), optional(b.watts, |v| format!("{v:.2} W")));
                metric(
                    ui,
                    tr("Remaining energy"),
                    optional(b.wh, |v| format!("{v:.2} Wh")),
                );
                metric(
                    ui,
                    tr("Full capacity"),
                    optional(b.full, |v| format!("{v:.2} Wh")),
                );
                if b.status == "Discharging"
                    && let (Some(w), Some(wh)) = (b.watts, b.wh)
                    && w > 0.0
                {
                    metric(ui, tr("Time remaining"), format!("{:.1} h", wh / w));
                }
            }
        }
    }

    pub fn containers(&mut self, ui: &mut Ui, paused: bool) {
        heading(ui, Page::Containers, "", "");
        let old = self.podman;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.podman, false, "Docker");
            ui.selectable_value(&mut self.podman, true, "Podman");
        });
        if old != self.podman {
            self.containers = Probe::default();
        }
        let engine = if self.podman { "podman" } else { "docker" };
        note(
            ui,
            tr("Running containers · requires CLI access to the selected engine."),
        );
        let Some(rows) = self
            .containers
            .poll(ui, paused, Duration::from_secs(3), move |_| {
                extra::containers(engine)
            })
        else {
            return;
        };
        if rows.is_empty() {
            empty(ui, tr("No running containers."));
        }
        for [name, cpu, ram, net, disk, pids] in rows {
            section(ui, name);
            metric(ui, "CPU", cpu);
            metric(ui, tr("Memory"), ram);
            metric(ui, tr("Network I/O"), net);
            metric(ui, tr("Storage I/O"), disk);
            metric(ui, tr("Processes"), pids);
        }
    }

    pub fn traffic(
        &mut self,
        ui: &mut Ui,
        latest: Option<&Update>,
        prefs: &Preferences,
        paused: bool,
    ) {
        section(ui, tr("TCP by process"));
        note(
            ui,
            tr(
                "Visible TCP sockets only · needs ss. Shared sockets count once. Short connections may be missed.",
            ),
        );
        let Some(tcp) = self.tcp.poll(
            ui,
            paused,
            Duration::from_millis(prefs.refresh_ms.max(1000).into()),
            |last| extra::tcp(last.as_deref()),
        ) else {
            return;
        };
        if tcp.baseline {
            loading(ui, tr("Waiting for comparable counters…"));
            return;
        }
        if tcp.rates.is_empty() {
            empty(ui, tr("No visible TCP connections."));
            return;
        }
        let names: std::collections::HashMap<_, _> = latest
            .and_then(|u| u.snapshot.processes.as_ref().ok())
            .into_iter()
            .flat_map(|p| &p.entries)
            .map(|p| (p.id.pid, p.name.as_ref()))
            .collect();
        for (pid, [rx, tx]) in &tcp.rates {
            let name = names.get(pid).copied().unwrap_or(MISSING);
            metric(
                ui,
                &format!("{name} · {pid}"),
                format!(
                    "↓ {}   ↑ {}",
                    rate(Some(*rx), prefs.rates_in_bits),
                    rate(Some(*tx), prefs.rates_in_bits)
                ),
            );
        }
    }
}
