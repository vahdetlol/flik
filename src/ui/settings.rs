use super::i18n::tr;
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
    latest: Option<&crate::sampling::Update>,
    sampler: &crate::sampling::Sampler,
) {
    ui.set_max_width(ui.available_width().min(640.0));
    let status = if store.error.is_some() {
        tr("Changes not saved")
    } else {
        tr("Saved automatically")
    };
    heading(ui, Page::Settings, status, "");
    if let Some(error) = &store.error {
        ui.colored_label(palette().error, error);
        if store.protected {
            note(
                ui,
                tr(
                    "The original file is unchanged. Changes apply only to this session until you replace it.",
                ),
            );
        }
        let label = if store.protected {
            tr("Replace file with current settings")
        } else {
            tr("Retry saving")
        };
        if ui.button(label).clicked() {
            store.protected = false;
            store.queue(*prefs);
        }
    }
    ui.horizontal(|ui| {
        ui.label(tr("Language"));
        ui.selectable_value(&mut prefs.turkish, false, "English");
        ui.selectable_value(&mut prefs.turkish, true, "Türkçe");
    });
    section(ui, tr("Desktop"));
    ui.checkbox(&mut prefs.tray, tr("Close to system tray"));
    if let Some(error) = &extras.tray_error {
        ui.colored_label(palette().warning, error);
    }
    let startup = extras
        .startup
        .get_or_insert_with(|| crate::desktop::autostart().map_err(|e| e.to_string()));
    match startup {
        Ok(enabled) => {
            if ui.checkbox(enabled, tr("Start Flik at login")).changed() {
                if let Err(e) = crate::desktop::set_autostart(*enabled) {
                    *startup = Err(e.to_string());
                }
            }
        }
        Err(e) => {
            ui.colored_label(palette().error, e.as_str());
            if ui.button(tr("Retry")).clicked() {
                extras.startup = None;
            }
        }
    }
    section(ui, tr("Notifications"));
    note(
        ui,
        tr("Notify at or above each percentage. Zero disables the alert. Requires notify-send."),
    );
    ui.horizontal_wrapped(|ui| {
        for (label, value) in ["CPU", "RAM", "GPU"].into_iter().zip(&mut prefs.thresholds) {
            ui.label(label);
            ui.add(DragValue::new(value).range(0..=100).suffix("%"));
        }
    });
    if let Some(e) = sampler.alert_error.lock().unwrap().as_ref() {
        ui.colored_label(palette().warning, e);
    }
    section(ui, tr("Export history"));
    note(
        ui,
        tr("CPU, memory, busiest GPU and summed interface rates. Choose an existing folder."),
    );
    let folder = extras
        .folder
        .get_or_insert_with(|| std::env::var("HOME").unwrap_or_else(|_| ".".into()));
    ui.horizontal_wrapped(|ui| {
        ui.text_edit_singleline(folder);
        for (name, json) in [("CSV", false), ("JSON", true)] {
            if ui
                .add_enabled(
                    latest.is_some() && !folder.is_empty(),
                    egui::Button::new(name),
                )
                .clicked()
                && let Some(u) = latest
            {
                extras.export =
                    Some(crate::export::save(&u.history, folder, json).map_err(|e| e.to_string()));
            }
        }
    });
    if let Some(result) = &extras.export {
        match result {
            Ok(path) => {
                ui.colored_label(palette().accent, path);
            }
            Err(error) => {
                ui.colored_label(palette().error, error);
            }
        }
    }
    section(ui, tr("Appearance"));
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
            ui.selectable_value(
                &mut prefs.theme,
                theme,
                tr(&format!("{theme:?}")).to_owned(),
            );
        }
    });
    if prefs.theme != Theme::Custom
        && ui
            .button(tr("Copy current colors to custom theme"))
            .clicked()
    {
        let p = resolve(ui.ctx(), prefs);
        prefs.background = p.canvas.to_array()[..3].try_into().unwrap();
        prefs.foreground = p.text.to_array()[..3].try_into().unwrap();
        prefs.accent = p.accent.to_array()[..3].try_into().unwrap();
        prefs.memory_color = p.memory.to_array()[..3].try_into().unwrap();
        prefs.gpu_color = p.gpu.to_array()[..3].try_into().unwrap();
        prefs.warning_color = p.warning.to_array()[..3].try_into().unwrap();
        prefs.error_color = p.error.to_array()[..3].try_into().unwrap();
        prefs.theme = Theme::Custom;
    }
    if prefs.theme == Theme::Custom {
        ui.horizontal_wrapped(|ui| {
            for (label, color) in [
                (tr("Background"), &mut prefs.background),
                (tr("Text"), &mut prefs.foreground),
                (tr("Accent / CPU"), &mut prefs.accent),
                (tr("Memory"), &mut prefs.memory_color),
                ("GPU", &mut prefs.gpu_color),
                (tr("Warning"), &mut prefs.warning_color),
                (tr("Error"), &mut prefs.error_color),
            ] {
                ui.color_edit_button_srgb(color);
                ui.label(label);
            }
        });
    }
    ui.checkbox(&mut prefs.compact, tr("Compact rows"));
    ui.checkbox(&mut prefs.grid, tr("Show chart grid and scale"));
    ComboBox::from_label(tr("Startup screen"))
        .selected_text(prefs.startup.label())
        .show_ui(ui, |ui| {
            for (page, _) in Page::TABS {
                ui.selectable_value(&mut prefs.startup, page, page.label());
            }
        });

    section(ui, tr("Overview panels"));
    for (position, index) in prefs.panel_order.into_iter().enumerate() {
        ui.horizontal(|ui| {
            for (target, arrow, hint) in [
                (position.checked_sub(1), "↑", tr("Move earlier")),
                (
                    (position + 1 < PANELS.len()).then_some(position + 1),
                    "↓",
                    tr("Move later"),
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
    ui.checkbox(&mut prefs.show_cores, tr("Show logical CPUs in Overview"));

    section(ui, tr("Sampling and units"));
    ui.horizontal(|ui| {
        ui.label(tr("Refresh interval"));
        ui.add(
            DragValue::new(&mut prefs.refresh_ms)
                .speed(25)
                .range(250..=10000)
                .suffix(" ms"),
        );
    });
    ui.horizontal(|ui| {
        ui.label(tr("Chart history"));
        ui.add(
            DragValue::new(&mut prefs.history_seconds)
                .range(30..=3600)
                .suffix(" s"),
        );
    });
    note(ui, tr("Pausing the display keeps recording history."));
    ui.horizontal(|ui| {
        ui.label(tr("Temperature"));
        ui.selectable_value(&mut prefs.fahrenheit, false, "°C");
        ui.selectable_value(&mut prefs.fahrenheit, true, "°F");
    });
    ui.horizontal(|ui| {
        ui.label(tr("Transfer rates"));
        ui.selectable_value(&mut prefs.rates_in_bits, false, tr("Bytes/s"));
        ui.selectable_value(&mut prefs.rates_in_bits, true, tr("Bits/s"));
    });

    section(ui, tr("Processes"));
    ui.checkbox(&mut prefs.process_tree, tr("Process tree"));
    ui.checkbox(
        &mut prefs.process_commands,
        tr("Show command lines instead of names"),
    );
    note(
        ui,
        tr("Click a column heading in Processes to save its sort order."),
    );

    section(ui, tr("Keyboard shortcuts"));
    metric(ui, tr("Switch tabs"), "Alt + 1–9");
    metric(ui, tr("System"), "Alt + 0");
    metric(ui, tr("Containers"), "Alt + D");
    metric(ui, tr("Sensors"), "Alt + 9");
    metric(ui, tr("Next tab"), "Ctrl + Tab");
    metric(ui, tr("Previous tab"), "Ctrl + Shift + Tab");
    metric(ui, tr("Open settings"), "Ctrl + ,  /  Alt + 8");
    metric(ui, tr("Close process details"), "Esc");
    metric(ui, tr("Pause or resume display"), "Ctrl + P");
    metric(ui, tr("Find a process"), "Ctrl + F");
    divider(ui);
    if ui.button(tr("Restore defaults")).clicked() {
        *prefs = Preferences::default();
        extras.fonts.reset(ui.ctx());
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(
            prefs.window_size.map(|v| v as f32).into(),
        ));
    }
}
