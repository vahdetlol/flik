use super::i18n::tr;
use super::{
    App,
    components::{divider, heading, loading, note},
    cpu, disks, gpu, memory,
    navigation::Page,
    network, processes, sensors,
    settings::{self, Preferences},
    theme::*,
};
use crate::sampling::Update;
use egui::{CentralPanel, Frame, Margin, ScrollArea, Stroke, Ui};

pub(super) fn show(ui: &mut Ui, app: &mut App) {
    let pad = if ui.available_width() < 620.0 { 10 } else { 18 };
    CentralPanel::no_frame()
        .frame(
            Frame::new()
                .fill(palette().canvas)
                .inner_margin(Margin::symmetric(pad, pad.min(12))),
        )
        .show(ui, |ui| {
            let prefs = &app.preferences;
            if prefs.compact || ui.available_height() < 350.0 {
                ui.spacing_mut().interact_size.y = 19.0;
                ui.spacing_mut().item_spacing.y = 2.0;
            }
            let latest = app.latest.as_ref();
            let snapshot = latest.map(|u| &u.snapshot);
            if app.page == Page::Processes {
                // This page keeps the search field and sort headers above its virtualized list.
                app.processes
                    .show(ui, snapshot.map(|s| &s.processes), &mut app.preferences);
                return;
            }
            let height = ui.available_height();
            let chart_height = (height * 0.33).clamp(110.0, 310.0);
            ScrollArea::vertical()
                .id_salt(app.page.label())
                .auto_shrink([false, false])
                .show(ui, |ui| match app.page {
                    Page::Overview => overview(
                        ui,
                        latest,
                        &app.preferences,
                        height,
                        &mut app.processes.summary,
                    ),
                    Page::Sensors => sensors::show(ui, latest, app.preferences.fahrenheit),
                    Page::Cpu => cpu::show(ui, latest, &app.preferences, chart_height, true),
                    Page::Memory => memory::show(ui, latest, &app.preferences, chart_height, true),
                    Page::Gpu => gpu::show(ui, latest, true, &app.preferences),
                    Page::Disks => {
                        disks::show(ui, snapshot.map(|s| &s.disk), true, &app.preferences)
                    }
                    Page::Network => {
                        app.extras.traffic(ui, latest, &app.preferences, app.paused);
                        divider(ui);
                        network::show(ui, latest, true, &app.preferences)
                    }
                    Page::System => app.extras.system(ui, latest, app.paused),
                    Page::Containers => app.extras.containers(ui, app.paused),
                    Page::Processes => unreachable!(),
                    Page::Settings => settings::show(
                        ui,
                        &mut app.preferences,
                        &mut app.store,
                        &mut app.extras,
                        latest,
                        &app.sampler,
                    ),
                });
        });
}

fn overview(
    ui: &mut Ui,
    latest: Option<&Update>,
    prefs: &Preferences,
    height: f32,
    summary: &mut Option<[usize; processes::SUMMARY_LIMIT]>,
) {
    let Some(update) = latest else {
        heading(ui, Page::Overview, "", "");
        loading(ui, tr("Waiting for the first sample…"));
        return;
    };
    let mut panels = [Page::Overview; 6];
    let mut count = 0;
    for index in prefs.panel_order {
        if prefs.panels[index] {
            panels[count] = settings::PANELS[index];
            count += 1;
        }
    }
    if count == 0 {
        note(
            ui,
            tr("All Overview panels are hidden. Choose panels in Settings."),
        );
        return;
    }
    let wide = count > 1 && ui.available_width() >= TWO_COLUMNS;
    let chart_height = (height * 0.22).clamp(88.0, 220.0);
    let snapshot = &update.snapshot;
    let bottom = ui.next_widget_position().y + height;
    let mut draw = |ui: &mut Ui, page: Page| match page {
        Page::Cpu => cpu::show(ui, latest, prefs, chart_height, false),
        Page::Memory => memory::show(ui, latest, prefs, chart_height, false),
        Page::Gpu => gpu::show(ui, latest, false, prefs),
        Page::Disks => disks::show(ui, Some(&snapshot.disk), false, prefs),
        Page::Network => network::show(ui, latest, false, prefs),
        Page::Processes => processes::summary(ui, &snapshot.processes, bottom, prefs, summary),
        _ => unreachable!(),
    };
    if wide {
        let top = ui.next_widget_position().y;
        let x = ui.available_rect_before_wrap().center().x;
        ui.spacing_mut().item_spacing.x = GUTTER * 2.0;
        ui.columns(2, |cols| {
            for col in &mut *cols {
                col.spacing_mut().item_spacing.x = GAP;
            }
            for (i, &page) in panels[..count].iter().enumerate() {
                let col = &mut cols[i % 2];
                if i >= 2 {
                    divider(col);
                }
                draw(col, page);
            }
        });
        ui.painter().vline(
            x,
            top..=ui.next_widget_position().y,
            Stroke::new(1.0, palette().rule),
        );
    } else {
        for (i, &page) in panels[..count].iter().enumerate() {
            if i > 0 {
                divider(ui);
            }
            draw(ui, page);
        }
    }
}
