mod charts;
mod components;
mod cpu;
mod dashboard;
mod disks;
mod extras;
mod fonts;
mod gpu;
mod i18n;
mod icons;
mod memory;
mod navigation;
mod network;
mod processes;
mod sensors;
mod settings;
mod theme;

pub use theme::install_theme;

use crate::{
    config::{Config, Store},
    sampling::{Sampler, Update},
};
use navigation::Page;

// rsvg-convert assets/flik.svg | magick png:- -depth 8 rgba:assets/flik.rgba
pub const ICON: &[u8; 64 * 64 * 4] = include_bytes!("../../assets/flik.rgba");

pub struct App {
    logo: Option<egui::TextureHandle>,
    config: Config,
    store: Store,
    colors: theme::Palette,
    sampler: Sampler,
    latest: Option<Update>,
    page: Page,
    paused: bool,
    hidden: bool,
    pub(crate) preferences: settings::Preferences,
    pub(crate) extras: extras::Extras,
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
            logo: None,
            extras: Default::default(),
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

    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        self.sampler.set_display_active(!hidden && !self.paused);
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        i18n::set(self.preferences.turkish);
        self.store.poll();
        let ctx = ui.ctx();
        self.extras.fonts.poll(ctx);
        if theme::resolve(ctx, &self.preferences) != self.colors {
            self.colors = theme::install_theme(ctx, &self.preferences);
        }
        self.refresh_display();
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
        let logo = self.logo.get_or_insert_with(|| {
            ctx.load_texture(
                "Flik",
                egui::ColorImage::from_rgba_unmultiplied([64, 64], ICON),
                egui::TextureOptions::LINEAR,
            )
        });
        navigation::toolbar(ui, &mut self.page, &mut self.paused, logo.id());
        if was_paused != self.paused {
            self.sampler
                .set_display_active(!self.paused && !self.hidden);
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
            if previous.turkish != self.preferences.turkish
                || theme::resolve(ui.ctx(), &self.preferences) != self.colors
            {
                ui.ctx().request_repaint();
            }
            self.store.queue(self.preferences);
        }
    }
}
