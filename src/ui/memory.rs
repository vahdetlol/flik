use super::{
    charts::PercentChart, components::*, navigation::Page, settings::Preferences, theme::*,
};
use crate::sampling::Update;
use eframe::egui::Ui;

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
            ("Available", bytes(m.available_bytes)),
            ("Free", bytes(m.free_bytes)),
            ("Cached", bytes(m.cached_bytes)),
            (
                "Swap used",
                if m.swap_total_bytes == 0 {
                    "Off".into()
                } else {
                    bytes(m.swap_used_bytes)
                },
            ),
        ],
    );
    if !detail {
        return;
    }
    section(ui, "Physical memory");
    metrics(
        ui,
        [
            ("Used", bytes(m.used_bytes)),
            ("Total", bytes(m.total_bytes)),
            ("Buffers", optional(m.buffers_bytes, bytes)),
            ("Shared", optional(m.shared_bytes, bytes)),
            ("Slab", optional(m.slab_bytes, bytes)),
        ],
    );
    section(ui, "Swap");
    if m.swap_total_bytes > 0 {
        usage(
            ui,
            "Used",
            ratio(m.swap_used_bytes, m.swap_total_bytes),
            palette().memory,
        );
        metrics(
            ui,
            [
                ("Free", bytes(m.swap_free_bytes)),
                ("Total", bytes(m.swap_total_bytes)),
            ],
        );
    } else {
        note(ui, "No swap configured.");
    }
    for zram in &m.zram {
        section(ui, &format!("zram{}", zram.index));
        metrics(
            ui,
            [
                ("Capacity", bytes(zram.disk_size_bytes)),
                ("RAM used", bytes(zram.memory_used_bytes)),
                ("Original", bytes(zram.original_data_bytes)),
                ("Compressed", bytes(zram.compressed_data_bytes)),
            ],
        );
    }
    if let Some(arc) = &m.zfs_arc {
        section(ui, "ZFS ARC");
        metrics(
            ui,
            [
                ("Size", bytes(arc.size_bytes)),
                ("Minimum", bytes(arc.min_size_bytes)),
            ],
        );
    }
}
