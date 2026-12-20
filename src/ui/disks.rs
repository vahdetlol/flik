use super::i18n::{tr, turkish};
use super::{components::*, navigation::Page, theme::*};
use crate::model::{
    Sample,
    disk::{Disk, Filesystem, Medium},
};
use egui::{Align, RichText, Ui, vec2};

pub fn show(
    ui: &mut Ui,
    reading: Option<&Sample<Disk>>,
    detail: bool,
    prefs: &crate::config::Preferences,
) {
    let data = reading.and_then(|r| r.as_ref().ok());
    let description = data.map(|d| {
        format!(
            "{} {} · {} {}",
            d.physical_disks.len(),
            if turkish() { "disk" } else { "physical" },
            d.filesystems.len(),
            if turkish() {
                "dosya sistemi"
            } else {
                "filesystems"
            }
        )
    });
    heading(ui, Page::Disks, description.as_deref().unwrap_or(""), "");
    let Some(disk) = sample(ui, reading) else {
        return;
    };
    if disk.filesystems.is_empty() {
        empty(ui, tr("No mounted filesystems reported."));
    }
    for fs in disk
        .filesystems
        .iter()
        .take(if detail { usize::MAX } else { 3 })
    {
        filesystem(ui, fs, detail);
    }
    source_errors(ui, &disk.errors);
    if !detail {
        return;
    }
    if !disk.physical_disks.is_empty() {
        section(ui, tr("Physical drives"));
        for drive in &disk.physical_disks {
            let names = drive
                .devices
                .iter()
                .filter_map(|id| disk.devices.get(id))
                .map(|device| device.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let medium = match drive.medium {
                Some(Medium::Hdd) => "HDD",
                Some(Medium::Ssd) => "SSD",
                Some(Medium::Nvme) => "NVMe",
                None => MISSING,
            };
            let temperature = optional(drive.temperature_celsius, |n| {
                temperature(n, prefs.fahrenheit)
            });
            metric(ui, &names, format!("{medium}   {temperature}"));
        }
    }
    section(ui, tr("Block device activity"));
    let wide = ui.available_width() >= 660.0;
    let weights = if wide {
        [1.5, 1.0, 1.1, 1.1, 0.7, 0.7]
    } else {
        [1.1, 0.0, 1.0, 1.0, 0.0, 0.65]
    };
    let (_, row) = ui.allocate_space(vec2(ui.available_width(), 20.0));
    let headers = cells(row, weights);
    for (i, title) in [
        tr("Device"),
        tr("Capacity"),
        tr("Read"),
        tr("Write"),
        "IOPS",
        tr("Busy"),
    ]
    .iter()
    .enumerate()
    {
        let rect = headers[i];
        if rect.width() > 0.0 {
            let align = if i == 0 { Align::LEFT } else { Align::RIGHT };
            cell(
                ui,
                rect,
                RichText::new(*title).size(SMALL).color(palette().muted),
                align,
            );
        }
    }
    for device in disk.devices.values() {
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), ui.spacing().interact_size.y));
        if !ui.is_rect_visible(row) {
            ui.skip_ahead_auto_ids(if wide { 6 } else { 4 });
            continue;
        }
        let [name, size, read, write, iops, busy] = cells(row, weights);
        let io = device.io.as_ref();
        cell(ui, name, RichText::new(&device.name), Align::LEFT);
        if wide {
            number(ui, size, optional(device.size_bytes, bytes));
            number(ui, iops, optional(io, |v| format!("{:.1}", v.iops)));
        }
        number(
            ui,
            read,
            rate(io.map(|v| v.read_bytes_per_second), prefs.rates_in_bits),
        );
        number(
            ui,
            write,
            rate(io.map(|v| v.write_bytes_per_second), prefs.rates_in_bits),
        );
        number(ui, busy, percent(io.map(|v| v.busy_percent)));
    }
}

fn filesystem(ui: &mut Ui, fs: &Filesystem, detail: bool) {
    let mount = fs.mounts.first().map(|m| m.mount_point.to_string_lossy());
    let label = mount.as_deref().unwrap_or(&fs.fs_type);
    let capacity = fs.capacity.as_ref();
    let percent = capacity.and_then(|c| ratio(c.used_bytes, c.total_bytes));
    usage(ui, label, percent, palette().memory).on_hover_ui(|ui| {
        ui.label(&fs.fs_type);
        if let Some(c) = capacity {
            ui.label(format!(
                "{} / {}",
                bytes(c.used_bytes),
                bytes(c.total_bytes)
            ));
        }
    });
    if detail {
        metrics(
            ui,
            [
                (tr("Type"), fs.fs_type.clone()),
                (tr("Total"), optional(capacity, |c| bytes(c.total_bytes))),
                (tr("Used"), optional(capacity, |c| bytes(c.used_bytes))),
                (
                    tr("Available"),
                    optional(capacity, |c| bytes(c.available_bytes)),
                ),
            ],
        );
        ui.add_space(GAP);
    }
}
