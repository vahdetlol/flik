mod collectors;
mod config;
mod history;
mod model;
mod sampling;
mod ui;

use config::Store;
use eframe::egui;
use sampling::Sampler;
use std::{thread, time::Duration};

fn main() -> eframe::Result {
    let loaded = Store::read();
    let prefs = loaded.as_ref().ok().copied().flatten().unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Flik")
            .with_inner_size(prefs.window_size.map(|v| v as f32))
            .with_min_inner_size([480.0, 340.0]),
        ..Default::default()
    };

    thread::scope(|scope| {
        eframe::run_native(
            "flik",
            options,
            Box::new(move |cc| {
                let ctx = cc.egui_ctx.clone();
                let theme = ui::install_theme(&ctx, &prefs);
                // In egui 0.37 a zero delay also schedules a settling frame.
                // An external data update needs only one pass.
                let notify = move || ctx.request_repaint_after(Duration::from_millis(1));
                let missing = matches!(loaded, Ok(None));
                let mut store = Store::open(scope, notify.clone(), loaded)?;
                if missing {
                    store.queue(prefs);
                }
                let sampler = Sampler::start(scope, prefs.sampling(), notify)?;
                Ok(Box::new(ui::App::new(prefs, sampler, store, theme)))
            }),
        )
    })
}

#[cfg(all(test, target_os = "linux"))]
mod validation;
