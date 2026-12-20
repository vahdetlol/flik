mod collectors;
mod config;
mod desktop;
mod export;
mod history;
mod model;
mod native;
mod sampling;
mod ui;

use config::Store;
use egui_winit::winit::event_loop::EventLoop;
use sampling::Sampler;
use std::thread;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let loaded = Store::read();
    let prefs = loaded.as_ref().ok().copied().flatten().unwrap_or_default();
    let events = EventLoop::<desktop::Event>::with_user_event().build()?;
    let proxy = events.create_proxy();
    let notify = move || {
        let _ = proxy.send_event(desktop::Event::Refresh);
    };

    thread::scope(|scope| {
        let ctx = egui::Context::default();
        let theme = ui::install_theme(&ctx, &prefs);
        let missing = matches!(loaded, Ok(None));
        let mut store = Store::open(scope, notify.clone(), loaded)?;
        if missing {
            store.queue(prefs);
        }
        let sampler = Sampler::start(scope, prefs.sampling(), notify)?;
        let mut app = ui::App::new(prefs, sampler, store, theme);
        app.extras.fonts.load(&ctx);
        native::run(events, ctx, app, prefs.window_size)
    })
}

#[cfg(all(test, target_os = "linux"))]
mod validation;
