use super::i18n::{tr, turkish};
use super::{
    charts::{Chart, Scale, Series},
    components::*,
    navigation::Page,
    theme::*,
};
use crate::model::gpu::{GpuDevice, GpuDriver, GpuStatus};
use egui::Ui;

pub fn show(
    ui: &mut Ui,
    latest: Option<&crate::sampling::Update>,
    detail: bool,
    prefs: &crate::config::Preferences,
) {
    let reading = latest.map(|u| &u.snapshot.gpu);
    let data = reading.and_then(|r| r.as_ref().ok());
    let count;
    let name: &str = match data {
        Some(g) if !detail && g.devices.len() > 1 => {
            count = format!(
                "{} {}",
                g.devices.len(),
                if turkish() { "aygıt" } else { "devices" }
            );
            &count
        }
        Some(g) => g.devices.first().map_or("", |d| d.name.as_str()),
        None => "",
    };
    heading(ui, Page::Gpu, name, "");
    let Some(gpu) = sample(ui, reading) else {
        return;
    };
    warnings(ui, gpu.errors.len(), || gpu.errors.join("\n"));
    if gpu.devices.is_empty() && gpu.errors.is_empty() {
        empty(ui, tr("No supported GPUs detected."));
    }
    for (index, device) in gpu.devices.iter().enumerate() {
        if !detail && gpu.devices.len() > 1 {
            let suffix = if device.metrics.usage_is_estimate {
                " (est.)"
            } else {
                ""
            };
            usage(
                ui,
                &format!("{}{suffix}", device.name),
                device.metrics.activity.usage_percent,
                palette().gpu,
            );
            continue;
        }
        if index > 0 {
            section(ui, &device.name);
        }
        if let Some(update) = latest {
            Chart {
                history: &update.history,
                series: &[Series {
                    name: &device.name,
                    color: palette().gpu,
                    value: &|p| p.gpu(&device.pci_address),
                    area: true,
                }],
                scale: Scale::Percent,
                grid: detail && prefs.grid,
            }
            .show(ui, if detail { 145.0 } else { 46.0 });
        }
        device_info(ui, device, detail, prefs.fahrenheit);
    }
}

fn device_info(ui: &mut Ui, device: &GpuDevice, detail: bool, fahrenheit: bool) {
    let m = &device.metrics;
    let state = match device.status {
        GpuStatus::Active => tr("Active"),
        GpuStatus::Suspended => tr("Suspended"),
        GpuStatus::Transitioning => tr("Changing state"),
        GpuStatus::Unknown => tr("Unknown"),
    };
    if detail {
        metric(ui, tr("PCI address"), &device.pci_address);
        let driver = match device.driver {
            GpuDriver::Nvidia => "NVIDIA",
            GpuDriver::Amdgpu => "amdgpu",
            GpuDriver::I915 => "i915",
            GpuDriver::Xe => "xe",
        };
        metric(ui, tr("Driver"), driver);
    }
    if detail || device.status != GpuStatus::Active {
        metric(ui, tr("Power state"), state);
    }
    let engine = if m.usage_is_estimate {
        tr("Usage (est.)")
    } else {
        tr("Usage")
    };
    usage(ui, engine, m.activity.usage_percent, palette().gpu);
    let vram = m
        .vram_used_bytes
        .zip(m.vram_total_bytes)
        .and_then(|(u, t)| ratio(u, t));
    if detail || vram.is_some() {
        usage(ui, "VRAM", vram, palette().gpu);
    }
    metrics(
        ui,
        [
            (
                tr("Temperature"),
                optional(m.temperature_celsius, |v| temperature(v, fahrenheit)),
            ),
            (
                tr("Power"),
                optional(m.power_draw_watts, |v| format!("{v:.1} W")),
            ),
        ],
    );
    warnings(ui, device.errors.len(), || device.errors.join("\n"));
    if !detail {
        return;
    }
    metrics(
        ui,
        [
            (tr("VRAM used"), optional(m.vram_used_bytes, bytes)),
            (tr("VRAM total"), optional(m.vram_total_bytes, bytes)),
            (
                tr("Core clock"),
                optional(m.core_clock_mhz, |v| format!("{v:.0} MHz")),
            ),
            (
                tr("Memory clock"),
                optional(m.memory_clock_mhz, |v| format!("{v:.0} MHz")),
            ),
            (
                tr("Fan speed"),
                optional(m.fan_speed_rpm, |v| format!("{v} RPM")),
            ),
            (
                tr("Fan target"),
                optional(m.fan_speed_percent, |v| format!("{v}%")),
            ),
            (
                tr("Power limit"),
                optional(m.power_limit_watts, |v| format!("{v:.1} W")),
            ),
            (
                tr("Clients"),
                optional(device.processes.as_ref(), |p| p.len().to_string()),
            ),
        ],
    );
    if m.activity.video_percent.is_some() {
        usage(ui, "Video", m.activity.video_percent, palette().gpu);
    } else {
        usage(ui, tr("Encoder"), m.activity.encoder_percent, palette().gpu);
        usage(ui, tr("Decoder"), m.activity.decoder_percent, palette().gpu);
    }
}
