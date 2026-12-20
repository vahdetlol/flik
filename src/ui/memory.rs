use super::i18n::tr;
use super::{
    charts::PercentChart, components::*, navigation::Page, settings::Preferences, theme::*,
};
use crate::sampling::Update;
use egui::Ui;

pub fn show(ui: &mut Ui, latest: Option<&Update>, prefs: &Preferences, height: f32, detail: bool) {
    let reading = latest.map(|u| &u.snapshot.memory);
    let data = reading.and_then(|r| r.as_ref().ok());
    let capacity = data.map(|m| format!("{} / {}", bytes(m.used_bytes), bytes(m.total_bytes)));
    heading(
        ui,
        Page::Memory,
        capacity.as_deref().unwrap_or(""),
        &percent(data.map(|m| m.usage_percent())),
    );
    if let Some(update) = latest {
        PercentChart {
            history: &update.history,
            value: |point| point.memory_percent,
            color: palette().memory,
            grid: prefs.grid,
        }
        .show(ui, height);
    }
    let Some(m) = sample(ui, reading) else { return };
    metrics(
        ui,
        [
            (tr("Available"), bytes(m.available_bytes)),
            (tr("Free"), bytes(m.free_bytes)),
            (tr("Cached"), bytes(m.cached_bytes)),
            (
                tr("Swap used"),
                if m.swap_total_bytes == 0 {
                    tr("Off").into()
                } else {
                    bytes(m.swap_used_bytes)
                },
            ),
        ],
    );
    if !detail {
        return;
    }
    section(ui, tr("Physical memory"));
    metrics(
        ui,
        [
            (tr("Used"), bytes(m.used_bytes)),
            (tr("Total"), bytes(m.total_bytes)),
            (tr("Buffers"), optional(m.buffers_bytes, bytes)),
            (tr("Shared"), optional(m.shared_bytes, bytes)),
            ("Slab", optional(m.slab_bytes, bytes)),
        ],
    );
    section(ui, tr("Swap"));
    if m.swap_total_bytes > 0 {
        usage(
            ui,
            tr("Used"),
            ratio(m.swap_used_bytes, m.swap_total_bytes),
            palette().memory,
        );
        metrics(
            ui,
            [
                (tr("Free"), bytes(m.swap_free_bytes)),
                (tr("Total"), bytes(m.swap_total_bytes)),
            ],
        );
    } else {
        empty(ui, tr("No swap configured."));
    }
    for zram in &m.zram {
        section(ui, &format!("zram{}", zram.index));
        metrics(
            ui,
            [
                (tr("Capacity"), bytes(zram.disk_size_bytes)),
                (tr("RAM used"), bytes(zram.memory_used_bytes)),
                (tr("Original"), bytes(zram.original_data_bytes)),
                (tr("Compressed"), bytes(zram.compressed_data_bytes)),
            ],
        );
    }
    if let Some(arc) = &m.zfs_arc {
        section(ui, "ZFS ARC");
        metrics(
            ui,
            [
                (tr("Size"), bytes(arc.size_bytes)),
                (tr("Minimum"), bytes(arc.min_size_bytes)),
            ],
        );
    }
}
