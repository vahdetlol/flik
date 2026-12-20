use super::i18n::tr;
use super::{charts, icons, navigation::Page, theme::*};
use crate::model::{Sample, SampleError};
use egui::{
    Align, Color32, Label, Layout, Rect, Response, RichText, Stroke, Ui, UiBuilder, pos2, vec2,
};

pub const MISSING: &str = "—";

pub fn bytes(n: u64) -> String {
    quantity(n as f64, "")
}

fn quantity(mut n: f64, suffix: &str) -> String {
    if n < 1024.0 {
        return format!("{n:.0} B{suffix}");
    }
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        n /= 1024.0;
        if n < 1024.0 {
            return format!("{n:.1} {unit}{suffix}");
        }
    }
    format!("{n:.1} EiB{suffix}")
}

pub fn rate(value: Option<f64>, bits: bool) -> String {
    optional(value, |n| {
        if !bits {
            return quantity(n, "/s");
        }
        let mut bps = n * 8.0;
        for unit in ["bit/s", "kbit/s", "Mbit/s", "Gbit/s", "Tbit/s", "Pbit/s"] {
            if bps < 1000.0 {
                return format!("{bps:.1} {unit}");
            }
            bps /= 1000.0;
        }
        format!("{bps:.1} Ebit/s")
    })
}

pub fn temperature(celsius: f32, fahrenheit: bool) -> String {
    if fahrenheit {
        format!("{:.1} °F", celsius * 1.8 + 32.0)
    } else {
        format!("{celsius:.1} °C")
    }
}

pub fn percent(value: Option<f32>) -> String {
    optional(value, |p| format!("{p:.1}%"))
}

pub fn ratio(used: u64, total: u64) -> Option<f32> {
    (total > 0).then(|| 100.0 * used as f32 / total as f32)
}

pub fn optional<T>(value: Option<T>, format: impl FnOnce(T) -> String) -> String {
    value.map_or_else(|| MISSING.into(), format)
}

pub fn sample<'a, T>(ui: &mut Ui, sample: Option<&'a Sample<T>>) -> Option<&'a T> {
    match sample {
        Some(Ok(data)) => return Some(data),
        None => loading(ui, tr("Waiting for the first sample…")),
        Some(Err(SampleError::Inactive)) => empty(ui, tr("Unsupported on this system.")),
        Some(Err(error)) => {
            let message = match error {
                _ if denied(error) => tr("⚠  Permission denied"),
                SampleError::Read(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                    tr("Unsupported on this system")
                }
                _ => tr("Unavailable · retrying on the next sample"),
            };
            ui.colored_label(palette().error, message)
                .on_hover_ui(|ui| {
                    ui.label(error.to_string());
                });
        }
    }
    None
}

pub fn loading(ui: &mut Ui, text: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(palette().accent, tr("•••  Loading"));
        ui.label(text);
    });
}

pub fn empty(ui: &mut Ui, text: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(palette().muted, tr("—  No data"));
        note(ui, text);
    });
}

pub fn denied(error: &SampleError) -> bool {
    matches!(error, SampleError::Read(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
}

pub fn note(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).color(palette().muted)).wrap());
}

pub fn warnings(ui: &mut Ui, count: usize, details: impl FnOnce() -> String) {
    reading_errors(ui, count, false, details);
}

pub fn reading_errors(
    ui: &mut Ui,
    count: usize,
    restricted: bool,
    details: impl FnOnce() -> String,
) {
    if count > 0 {
        let (message, color) = if restricted {
            (
                tr("⚠  Permission denied for some readings"),
                palette().error,
            )
        } else {
            (tr("Some readings unavailable"), palette().warning)
        };
        ui.label(
            RichText::new(format!("{message} ({count})"))
                .size(SMALL)
                .color(color),
        )
        .on_hover_ui(|ui| {
            ui.label(details());
        });
    }
}

pub fn source_errors(ui: &mut Ui, errors: &[(String, SampleError)]) {
    reading_errors(
        ui,
        errors.len(),
        errors.iter().any(|(_, e)| denied(e)),
        || {
            errors
                .iter()
                .take(8)
                .map(|(path, e)| format!("{path} · {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        },
    );
}

/// One line with a fixed title and reading. Only the device description elides.
pub fn heading(ui: &mut Ui, page: Page, detail: &str, reading: &str) {
    let color = match page {
        Page::Cpu => palette().cpu,
        Page::Memory => palette().memory,
        Page::Gpu => palette().gpu,
        _ => palette().label,
    };
    ui.horizontal(|ui| {
        let (_, icon) = ui.allocate_space(vec2(16.0, 16.0));
        icons::page(ui.painter(), icon.center(), page, color);
        ui.heading(page.label());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !reading.is_empty() {
                ui.label(
                    RichText::new(reading)
                        .color(color)
                        .monospace()
                        .size(READING),
                );
            }
            if !detail.is_empty() {
                ui.add(Label::new(RichText::new(detail).color(palette().muted)).truncate());
            }
        });
    });
}

pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(GAP);
    ui.horizontal(|ui| {
        ui.add(Label::new(RichText::new(title).color(palette().text).size(15.0)).truncate());
        let (_, rule) = ui.allocate_space(vec2(ui.available_width(), 1.0));
        ui.painter().hline(
            rule.x_range(),
            rule.center().y,
            Stroke::new(1.0, palette().rule),
        );
    });
}

pub fn divider(ui: &mut Ui) {
    ui.add_space(GAP);
    ui.separator();
    ui.add_space(3.0);
}

pub fn metric(ui: &mut Ui, label: &str, value: impl Into<String>) -> Response {
    let (_, row) = ui.allocate_space(vec2(ui.available_width(), ui.spacing().interact_size.y));
    metric_at(ui, row, label, value)
}

fn metric_at(ui: &mut Ui, row: Rect, label: &str, value: impl Into<String>) -> Response {
    let [name, reading] = cells(row, [0.48, 0.52]);
    cell(
        ui,
        name,
        RichText::new(label).color(palette().label),
        Align::LEFT,
    );
    number(ui, reading, value)
}

pub fn metrics<const N: usize>(ui: &mut Ui, rows: [(&str, String); N]) {
    let columns = if ui.available_width() >= 430.0 { 2 } else { 1 };
    let gap = GUTTER * 1.5;
    let height = ui.spacing().interact_size.y;
    let mut values = rows.into_iter();
    while values.len() > 0 {
        let (_, row) = ui.allocate_space(vec2(ui.available_width(), height));
        let width = (row.width() + gap) / columns as f32 - gap;
        for (col, (label, value)) in values.by_ref().take(columns).enumerate() {
            if ui.is_rect_visible(row) {
                let pos = row.min + vec2(col as f32 * (width + gap), 0.0);
                metric_at(
                    ui,
                    Rect::from_min_size(pos, vec2(width, height)),
                    label,
                    value,
                );
            } else {
                ui.skip_ahead_auto_ids(2);
            }
        }
    }
}

/// Split a table row by relative weights, reserving a small inter-cell gap.
pub fn cells<const N: usize>(rect: Rect, weights: [f32; N]) -> [Rect; N] {
    let visible = weights.iter().filter(|w| **w > 0.0).count();
    let gaps = GAP * visible.saturating_sub(1) as f32;
    let unit = (rect.width() - gaps).max(0.0) / weights.iter().sum::<f32>();
    let mut x = rect.left();
    weights.map(|weight| {
        let width = weight * unit;
        let cell = Rect::from_min_size(pos2(x, rect.top()), vec2(width, rect.height()));
        if weight > 0.0 {
            x += width + GAP;
        }
        cell
    })
}

pub fn cell(ui: &mut Ui, rect: Rect, text: RichText, align: Align) -> Response {
    let layout = if align == Align::RIGHT {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let mut cell = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
    cell.shrink_clip_rect(rect);
    cell.add(Label::new(text).truncate())
}

pub fn number(ui: &mut Ui, rect: Rect, value: impl Into<String>) -> Response {
    cell(ui, rect, RichText::new(value).monospace(), Align::RIGHT)
}

pub fn usage(ui: &mut Ui, label: &str, value: Option<f32>, color: Color32) -> Response {
    let (_, row) = ui.allocate_space(vec2(ui.available_width(), ui.spacing().interact_size.y));
    let end = row.right() - 54.0;
    let start = row.left() + (row.width() * 0.34).min(150.0);
    let name = Rect::from_min_max(row.min, pos2(start, row.bottom()));
    cell(
        ui,
        name,
        RichText::new(label).color(palette().label),
        Align::LEFT,
    );
    let bar = Rect::from_center_size(
        pos2((start + end) * 0.5, row.center().y),
        vec2((end - start - 12.0).max(0.0), 5.0),
    );
    charts::meter(ui, bar, value, color);
    number(
        ui,
        Rect::from_min_max(pos2(end, row.top()), row.max),
        percent(value),
    )
}
