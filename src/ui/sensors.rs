use super::i18n::tr;
use super::{components::*, navigation::Page};
use crate::{model::sensors::SensorSource, sampling::Update};
use egui::{Rect, Ui, vec2};

pub(super) fn source_name(source: &SensorSource) -> String {
    match &source.label {
        Some(label) => format!("{label} · {}", source.driver),
        None => source.driver.clone(),
    }
}

pub fn show(ui: &mut Ui, latest: Option<&Update>, fahrenheit: bool) {
    heading(ui, Page::Sensors, tr("Hardware readings"), "");
    let reading = latest.map(|u| &u.snapshot.sensors);
    let Some(sensors) = sample(ui, reading) else {
        return;
    };
    if sensors.cpu_temperatures.is_empty() && sensors.fans.is_empty() && sensors.power.is_empty() {
        empty(ui, tr("No sensor readings available."));
    }
    if !sensors.cpu_temperatures.is_empty() {
        section(ui, tr("CPU temperatures"));
    }
    for temp in &sensors.cpu_temperatures {
        sensor(ui, &temp.source, || temperature(temp.celsius, fahrenheit));
    }
    if !sensors.fans.is_empty() {
        section(ui, tr("Fans"));
    }
    for fan in &sensors.fans {
        sensor(ui, &fan.source, || format!("{} RPM", fan.rpm));
    }
    if !sensors.power.is_empty() {
        section(ui, tr("Power"));
        note(
            ui,
            tr("Energy per sensor since continuous monitoring began. Readings may overlap."),
        );
    }
    for power in &sensors.power {
        sensor(ui, &power.source, || {
            format!("{:.2} W · {:.3} Wh", power.watts, power.energy_wh)
        });
    }
    source_errors(ui, &sensors.errors);
}

fn sensor(ui: &mut Ui, source: &SensorSource, value: impl FnOnce() -> String) {
    let size = vec2(ui.available_width(), ui.spacing().interact_size.y);
    if ui.is_rect_visible(Rect::from_min_size(ui.next_widget_position(), size)) {
        metric(ui, &source_name(source), value()).on_hover_ui(|ui| {
            ui.label(&source.path);
        });
    } else {
        ui.allocate_space(size);
        ui.skip_ahead_auto_ids(2);
    }
}
