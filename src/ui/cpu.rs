use super::i18n::tr;
use super::{
    charts::{self, PercentChart, Series},
    components::*,
    navigation::Page,
    sensors::source_name,
    settings::Preferences,
    theme::*,
};
use crate::{
    history::History,
    model::{cpu::Cpu, sensors::Sensors},
    sampling::Update,
};
use egui::{Rect, Ui, vec2};

pub fn show(ui: &mut Ui, latest: Option<&Update>, prefs: &Preferences, height: f32, detail: bool) {
    let reading = latest.map(|u| &u.snapshot.cpu);
    let data = reading.and_then(|r| r.as_ref().ok());
    heading(
        ui,
        Page::Cpu,
        data.and_then(|c| c.model_name.as_deref()).unwrap_or(""),
        &percent(data.and_then(|c| c.usage_percent)),
    );
    if let Some(update) = latest {
        PercentChart {
            history: &update.history,
            value: |point| point.cpu_percent,
            color: palette().cpu,
            grid: prefs.grid,
        }
        .show(ui, height);
    }
    let sensors = latest.map(|u| &u.snapshot.sensors);
    if let Some(cpu) = sample(ui, reading) {
        let temp = sensors
            .and_then(|r| r.as_ref().ok())
            .and_then(Sensors::cpu_temperature);
        let sensor_label = temp.map(|t| source_name(&t.source));
        metrics(
            ui,
            [
                (tr("Logical CPUs"), cpu.logical_core_count().to_string()),
                (
                    tr("Cores"),
                    optional(cpu.physical_core_count, |n| n.to_string()),
                ),
                (
                    tr("Load (1 min)"),
                    optional(cpu.load_average, |avg| format!("{:.2}", avg[0])),
                ),
                (
                    sensor_label.as_deref().unwrap_or(tr("Temperature")),
                    optional(temp, |t| temperature(t.celsius, prefs.fahrenheit)),
                ),
            ],
        );
        if detail {
            let times = cpu.times.as_ref();
            section(ui, tr("CPU time"));
            metrics(
                ui,
                [
                    (tr("User"), percent(times.map(|t| t.user_percent))),
                    (tr("System"), percent(times.map(|t| t.system_percent))),
                    (tr("Idle"), percent(times.map(|t| t.idle_percent))),
                    (
                        tr("I/O wait"),
                        percent(times.and_then(|t| t.iowait_percent)),
                    ),
                    ("Nice", percent(times.map(|t| t.nice_percent))),
                    (tr("Steal"), percent(times.and_then(|t| t.steal_percent))),
                    (tr("Interrupts"), percent(times.and_then(|t| t.irq_percent))),
                    (
                        tr("Soft IRQ"),
                        percent(times.and_then(|t| t.softirq_percent)),
                    ),
                    (
                        tr("Load (5 min)"),
                        optional(cpu.load_average, |a| format!("{:.2}", a[1])),
                    ),
                    (
                        tr("Load (15 min)"),
                        optional(cpu.load_average, |a| format!("{:.2}", a[2])),
                    ),
                ],
            );
            source_errors(ui, &cpu.errors);
        }
        if (detail || prefs.show_cores)
            && let Some(update) = latest
        {
            logical_cpus(ui, cpu, &update.history, detail);
        }
    }
}

fn logical_cpus(ui: &mut Ui, cpu: &Cpu, history: &History, detail: bool) {
    if cpu.logical_cpus.is_empty() {
        return;
    }
    let min_width = if detail { 230.0 } else { 148.0 };
    let columns = ((ui.available_width() + GAP) / (min_width + GAP))
        .floor()
        .max(1.0) as usize;
    let limit = if detail {
        cpu.logical_core_count()
    } else {
        columns * 3
    };
    let shown = limit.min(cpu.logical_core_count());
    let title = if shown < cpu.logical_core_count() {
        format!(
            "{} · {shown} / {}",
            tr("Logical CPUs"),
            cpu.logical_core_count()
        )
    } else {
        tr("Logical CPUs").into()
    };
    section(ui, &title);
    let spacing = ui.spacing();
    let height = spacing.interact_size.y + spacing.item_spacing.y + charts::SPARKLINE_HEIGHT;
    for row in cpu.logical_cpus[..shown].chunks(columns) {
        let size = vec2(ui.available_width(), height);
        if !ui.is_rect_visible(Rect::from_min_size(ui.next_widget_position(), size)) {
            ui.allocate_space(size);
            ui.skip_ahead_auto_ids(columns);
            continue;
        }
        ui.columns(columns, |cols| {
            for (col, core) in cols.iter_mut().zip(row) {
                let label = if detail {
                    let mhz = optional(core.frequency_mhz, |n| format!("{:.2} GHz", n / 1000.0));
                    format!("{}   {mhz}", core.id)
                } else {
                    format!("CPU {}", core.id)
                };
                metric(col, &label, percent(core.usage_percent));
                charts::sparkline(
                    col,
                    history,
                    Series {
                        name: &label,
                        color: palette().cpu,
                        value: &|p| p.core(core.id),
                        area: false,
                    },
                );
            }
        });
    }
}
