mod charts;
mod components;
mod cpu;
mod dashboard;
mod disks;
mod gpu;
mod icons;
mod memory;
mod navigation;
mod network;
mod processes;
mod settings;
mod theme;

pub use theme::install_theme;

use crate::{
    config::{Config, Store},
    sampling::{Sampler, Update},
};
use eframe::egui;
use navigation::Page;

pub struct App {
    config: Config,
    store: Store,
    colors: theme::Palette,
    sampler: Sampler,
    latest: Option<Update>,
    page: Page,
    paused: bool,
    hidden: bool,
    preferences: settings::Preferences,
    processes: processes::View,
}

impl App {
    pub fn new(
        preferences: settings::Preferences,
        sampler: Sampler,
        store: Store,
        colors: theme::Palette,
    ) -> Self {
        Self {
            config: preferences.sampling(),
            colors,
            store,
            sampler,
            latest: None,
            page: preferences.startup,
            paused: false,
            hidden: false,
            preferences,
            processes: processes::View::default(),
        }
    }

    fn refresh_display(&mut self) {
        if !self.paused && !self.hidden && self.sampler.try_update(&mut self.latest) {
            self.processes.invalidate();
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.store.poll();
        // eframe can run logic alone while minimized or fully occluded.
        // Unknown visibility (e.g. some Wayland compositors) stays live.
        let hidden = ctx.input(|i| i.viewport().visible() == Some(false));
        if self.hidden != hidden {
            self.hidden = hidden;
            self.sampler.set_display_active(!hidden && !self.paused);
        }
        if hidden {
            return;
        }
        if theme::resolve(ctx, &self.preferences) != self.colors {
            self.colors = theme::install_theme(ctx, &self.preferences);
        }
        self.refresh_display();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let previous = self.preferences;
        // Wayland does not expose the window position or inner_rect.
        if let Some(size) = ui.ctx().input(|i| {
            let v = i.viewport();
            let normal = [v.minimized, v.maximized, v.fullscreen]
                .iter()
                .all(|b| *b != Some(true));
            normal.then(|| i.viewport_rect().size())
        }) && size.x >= 480.0
            && size.y >= 340.0
        {
            self.preferences.window_size = [
                size.x.round().min(16384.0) as u32,
                size.y.round().min(16384.0) as u32,
            ];
        }
        if ui
            .ctx()
            .input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F))
        {
            self.page = Page::Processes;
            self.processes.focus_search = true;
        }
        let was_paused = self.paused;
        navigation::toolbar(ui, &mut self.page, &mut self.paused);
        if was_paused != self.paused {
            self.sampler.set_display_active(!self.paused && !self.hidden);
            self.refresh_display();
        }
        navigation::status(
            ui,
            &self.config,
            self.latest.as_ref(),
            self.paused,
            self.page,
            self.store.error.as_deref(),
        );
        dashboard::show(ui, self);
        self.processes.dialog(ui.ctx(), &self.sampler);
        if self.preferences != previous {
            // The process page already rebuilt its rows for this interaction.
            if self.page != Page::Processes
                && (previous.process_tree != self.preferences.process_tree
                    || previous.process_sort_column != self.preferences.process_sort_column
                    || previous.descending != self.preferences.descending)
            {
                self.processes.invalidate();
            }
            let config = self.preferences.sampling();
            if config != self.config {
                self.config = config;
                self.sampler.configure(config);
            }
            if theme::resolve(ui.ctx(), &self.preferences) != self.colors {
                ui.ctx().request_repaint();
            }
            self.store.queue(self.preferences);
        }
    }
}
