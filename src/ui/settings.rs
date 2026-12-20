use super::{components::*, navigation::Page, theme::*};
pub use crate::config::Preferences;
use crate::config::{Store, Theme};
use egui::{ComboBox, DragValue, Ui};

pub const PANELS: [Page; 6] = [
    Page::Cpu,
    Page::Memory,
    Page::Gpu,
    Page::Disks,
    Page::Network,
    Page::Processes,
];

pub fn show(
    ui: &mut Ui,
    prefs: &mut Preferences,
    store: &mut Store,
    extras: &mut super::extras::Extras,
) {
    ui.set_max_width(ui.available_width().min(640.0));
    let status = if store.error.is_some() {
        "Changes not saved"
    } else {
        "Saved automatically"
    };
    heading(ui, Page::Settings, status, "");
    if let Some(error) = &store.error {
        ui.colored_label(palette().error, error);
        if store.protected {
            note(
                ui,
                "The original file is unchanged. Changes apply only to this session until you replace it.",
            );
        }
        let label = if store.protected {
            "Replace file with current settings"
        } else {
            "Retry saving"
        };
        if ui.button(label).clicked() {
            store.protected = false;
            store.queue(*prefs);
        }
    }
    section(ui, "Appearance");
    extras.fonts.controls(ui);
    ui.horizontal_wrapped(|ui| {
        for theme in [
            Theme::Dark,
            Theme::Light,
            Theme::System,
            Theme::Catppuccin,
            Theme::Nord,
            Theme::Gruvbox,
            Theme::Black,
            Theme::Custom,
        ] {
            ui.selectable_value(&mut prefs.theme, theme, format!("{theme:?}"));
        }
    });
    if prefs.theme == Theme::Custom {
        ui.horizontal_wrapped(|ui| {
            for (label, color) in [
                ("Background", &mut prefs.background),
                ("Text", &mut prefs.foreground),
                ("Accent / CPU", &mut prefs.accent),
                ("Memory", &mut prefs.memory_color),
                ("GPU", &mut prefs.gpu_color),
            ] {
                ui.color_edit_button_srgb(color);
                ui.label(label);
            }
        });
    }
    ui.checkbox(&mut prefs.compact, "Compact rows");
    ui.checkbox(&mut prefs.grid, "Show chart grid and scale");
    ComboBox::from_label("Startup screen")
        .selected_text(prefs.startup.label())
        .show_ui(ui, |ui| {
            for (page, _) in Page::TABS {
                ui.selectable_value(&mut prefs.startup, page, page.label());
            }
        });

    section(ui, "Overview panels");
    for (position, index) in prefs.panel_order.into_iter().enumerate() {
        ui.horizontal(|ui| {
            for (target, arrow, hint) in [
                (position.checked_sub(1), "↑", "Move earlier"),
                (
                    (position + 1 < PANELS.len()).then_some(position + 1),
                    "↓",
                    "Move later",
                ),
            ] {
                if ui
                    .add_enabled(target.is_some(), egui::Button::new(arrow))
                    .on_hover_text(hint)
                    .clicked()
                    && let Some(target) = target
                {
                    prefs.panel_order.swap(position, target);
                }
            }
            ui.checkbox(&mut prefs.panels[index], PANELS[index].label());
        });
    }
    ui.checkbox(&mut prefs.show_cores, "Show logical CPUs in Overview");

    section(ui, "Sampling and units");
    ui.horizontal(|ui| {
        ui.label("Refresh interval");
        ui.add(
            DragValue::new(&mut prefs.refresh_ms)
                .speed(25)
                .range(250..=10000)
                .suffix(" ms"),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Chart history");
        ui.add(
            DragValue::new(&mut prefs.history_seconds)
                .range(30..=3600)
                .suffix(" s"),
        );
    });
    note(ui, "Pausing the display keeps recording history.");
    ui.horizontal(|ui| {
        ui.label("Temperature");
        ui.selectable_value(&mut prefs.fahrenheit, false, "°C");
        ui.selectable_value(&mut prefs.fahrenheit, true, "°F");
    });
    ui.horizontal(|ui| {
        ui.label("Transfer rates");
        ui.selectable_value(&mut prefs.rates_in_bits, false, "Bytes/s");
        ui.selectable_value(&mut prefs.rates_in_bits, true, "Bits/s");
    });

    section(ui, "Processes");
    ui.checkbox(&mut prefs.process_tree, "Process tree");
    ui.checkbox(
        &mut prefs.process_commands,
        "Show command lines instead of names",
    );
    note(
        ui,
        "Click a column heading in Processes to save its sort order.",
    );

    section(ui, "Keyboard shortcuts");
    metric(ui, "Switch tabs", "Alt + 1–9");
    metric(ui, "Sensors", "Alt + 9");
    metric(ui, "Next tab", "Ctrl + Tab");
    metric(ui, "Previous tab", "Ctrl + Shift + Tab");
    metric(ui, "Open settings", "Ctrl + ,  or  Alt + 8");
    metric(ui, "Close process details", "Esc");
    metric(ui, "Pause or resume display", "Ctrl + P");
    metric(ui, "Find a process", "Ctrl + F");
    divider(ui);
    if ui.button("Restore defaults").clicked() {
        *prefs = Preferences::default();
        extras.fonts.reset(ui.ctx());
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(
            prefs.window_size.map(|v| v as f32).into(),
        ));
    }
}
