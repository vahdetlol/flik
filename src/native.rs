//! Single-window egui integration. Worker events and egui deadlines wake the
//! event loop, so a static window needs no polling or graphics driver context.
mod damage;
mod raster;

use crate::{
    desktop::{self, Event},
    ui::App,
};
use egui::{Context, ViewportBuilder, ViewportId};
use egui_winit::winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{KeyEvent, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, DeviceEvents, EventLoop, OwnedDisplayHandle},
    platform::wayland::ActiveEventLoopExtWayland,
    window::{Window, WindowId},
};
use std::{
    error::Error,
    num::NonZeroU32,
    rc::Rc,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run(events: EventLoop<Event>, ctx: Context, app: App, size: [u32; 2]) -> Result<()> {
    let mut desktop = Desktop {
        ctx,
        app,
        size,
        view: None,
        painter: Default::default(),
        proxy: events.create_proxy(),
        tray: None,
        tray_mode: None,
        error: None,
    };
    events.set_control_flow(ControlFlow::Wait);
    events.run_app(&mut desktop)?;
    desktop.error.map_or(Ok(()), Err)
}

struct Desktop {
    ctx: Context,
    app: App,
    size: [u32; 2],
    view: Option<View>,
    painter: raster::Painter,
    proxy: egui_winit::winit::event_loop::EventLoopProxy<Event>,
    tray: Option<desktop::Handle>,
    tray_mode: Option<bool>,
    error: Option<Box<dyn Error>>,
}

impl Desktop {
    fn hide(&mut self, events: &ActiveEventLoop) {
        self.size = self.app.preferences.window_size;
        if let Some(mut view) = self.view.take() {
            view.painter.forget_surface();
            self.painter = view.painter;
        }
        self.app.set_hidden(true);
        events.set_control_flow(ControlFlow::Wait);
    }

    fn sync_tray(&mut self) {
        let prefs = self.app.preferences;
        let mode = prefs.tray.then_some(prefs.turkish);
        if self.tray_mode == mode {
            return;
        }
        self.tray_mode = mode;
        if let Some(old) = self.tray.take() {
            old.shutdown().wait();
        }
        self.app.extras.tray_error = None;
        if let Some(turkish) = mode {
            match desktop::start(self.proxy.clone(), turkish) {
                Ok(handle) => self.tray = Some(handle),
                Err(e) => self.app.extras.tray_error = Some(e.to_string()),
            }
        }
        if let Some(view) = &mut self.view {
            view.request_redraw();
        }
    }
}
impl ApplicationHandler<Event> for Desktop {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.view.is_none() {
            events.listen_device_events(DeviceEvents::Never);
            match View::new(events, &self.ctx, self.size) {
                Ok(mut view) => {
                    view.painter = std::mem::take(&mut self.painter);
                    self.view = Some(view);
                }
                Err(error) => {
                    self.error = Some(error);
                    events.exit();
                }
            }
        }
    }

    fn new_events(&mut self, events: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            events.set_control_flow(ControlFlow::Wait);
            if let Some(view) = &mut self.view {
                view.request_redraw();
            }
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, event: Event) {
        match event {
            Event::Quit => return events.exit(),
            Event::Toggle if self.view.is_some() => return self.hide(events),
            Event::Offline | Event::Toggle => {
                if matches!(event, Event::Offline) {
                    self.tray = None;
                    self.app.extras.tray_error = Some("StatusNotifierWatcher offline".into());
                }
                if self.view.is_none() {
                    self.app.set_hidden(false);
                    self.resumed(events);
                }
            }
            Event::Refresh => {}
        }
        if let Some(view) = &mut self.view {
            view.schedule(events);
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(view) = &mut self.view else { return };
        if view.window.id() != id {
            return;
        }
        match event {
            WindowEvent::Moved(_) => return,
            WindowEvent::Resized(size) if view.drawn_size == Some(size) => return,
            WindowEvent::CursorMoved { position, .. } => {
                if view.cursor.replace(position) == Some(position) {
                    return;
                }
                // Keep the latest position between button, wheel and key events.
                let pending = &mut view.input.egui_input_mut().events;
                if matches!(pending.last(), Some(egui::Event::PointerMoved(_))) {
                    pending.pop();
                }
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::ScaleFactorChanged { .. } => {
                view.cursor = None;
            }
            _ => {}
        }
        if matches!(event, WindowEvent::CloseRequested)
            && self.tray.as_ref().is_some_and(|t| !t.is_closed())
        {
            return self.hide(events);
        }
        let response = view.input.on_window_event(&view.window, &event);
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => events.exit(),
            WindowEvent::Occluded(hidden) => {
                view.occluded = hidden;
                self.app.set_hidden(hidden);
                if hidden {
                    view.surface = None;
                    view.drawn_size = None;
                    view.painter.forget_surface();
                    view.redraw_requested = false;
                    events.set_control_flow(ControlFlow::Wait);
                } else {
                    view.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if !view.occluded
                    && let Err(error) = view.draw(events, &self.ctx, &mut self.app)
                {
                    self.error = Some(error);
                    events.exit();
                }
                self.sync_tray();
            }
            WindowEvent::MouseInput { .. }
            | WindowEvent::KeyboardInput {
                event: KeyEvent { repeat: false, .. },
                ..
            } => {
                view.request_redraw();
            }
            _ if response.repaint => view.schedule(events),
            _ => {}
        }
    }
}

struct View {
    window: Rc<Window>,
    input: egui_winit::State,
    display: softbuffer::Context<OwnedDisplayHandle>,
    surface: Option<softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>>,
    peak_pixels: usize,
    painter: raster::Painter,
    occluded: bool,
    redraw_requested: bool,
    next_frame: Instant,
    unchanged_frames: u8,
    drawn_size: Option<PhysicalSize<u32>>,
    cursor: Option<PhysicalPosition<f64>>,
}

impl View {
    fn new(events: &ActiveEventLoop, ctx: &Context, size: [u32; 2]) -> Result<Self> {
        let builder = ViewportBuilder::default()
            .with_title("Flik")
            .with_app_id("flik")
            .with_icon(egui::IconData {
                rgba: crate::ui::ICON.to_vec(),
                width: 64,
                height: 64,
            })
            .with_inner_size(size.map(|n| n as f32))
            .with_min_inner_size([480.0, 340.0]);
        let window = Rc::new(egui_winit::create_window(ctx, events, &builder)?);
        let input = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            events,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(1024),
        );
        window.request_redraw();
        Ok(Self {
            window,
            input,
            display: softbuffer::Context::new(events.owned_display_handle())?,
            surface: None,
            peak_pixels: 0,
            painter: raster::Painter::default(),
            occluded: false,
            redraw_requested: true,
            next_frame: Instant::now(),
            unchanged_frames: 0,
            drawn_size: None,
            cursor: None,
        })
    }

    fn request_redraw(&mut self) {
        if !self.occluded && !self.redraw_requested {
            self.redraw_requested = true;
            self.window.request_redraw();
        }
    }

    fn schedule(&mut self, events: &ActiveEventLoop) {
        if self.occluded || self.redraw_requested {
            return;
        }
        if Instant::now() >= self.next_frame {
            self.request_redraw();
        } else {
            events.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
        }
    }

    fn draw(&mut self, events: &ActiveEventLoop, ctx: &Context, app: &mut App) -> Result<()> {
        let requested = std::mem::take(&mut self.redraw_requested);
        let size = self.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        if !requested {
            // The compositor can send redraws independently of our own timer.
            if self.drawn_size == Some(size) {
                if !events.is_wayland()
                    && let Some(surface) = self.surface.as_mut()
                {
                    // X11 Expose needs the retained pixels, no egui layout.
                    let buffer = surface.buffer_mut()?;
                    if buffer.age() == 1 {
                        buffer.present()?;
                    }
                }
                return Ok(());
            }
            if Instant::now() < self.next_frame {
                self.schedule(events);
                return Ok(());
            }
        }
        let started = Instant::now();
        let info = self
            .input
            .egui_input_mut()
            .viewports
            .entry(ViewportId::ROOT)
            .or_default();
        egui_winit::update_viewport_info(info, ctx, &self.window, false);
        let input = self.input.take_egui_input(&self.window);
        let has_input = !input.events.is_empty();
        let mut output = ctx.run_ui(input, |ui| app.ui(ui));
        self.input
            .handle_platform_output(&self.window, output.platform_output);
        let mut repaint = None;
        if let Some(root) = output.viewport_output.remove(&ViewportId::ROOT) {
            let info = self
                .input
                .egui_input_mut()
                .viewports
                .entry(ViewportId::ROOT)
                .or_default();
            egui_winit::process_viewport_commands(
                ctx,
                info,
                root.commands,
                &self.window,
                &mut Vec::new(),
            );
            repaint = Instant::now().checked_add(root.repaint_delay);
        }

        // Wayland's two shared buffers grow but never shrink. Release the old
        // pool when restoring from a much larger window or monitor.
        let pixels = size.width as usize * size.height as usize;
        if self.surface.is_none() || pixels < self.peak_pixels / 2 {
            self.painter.forget_surface();
            self.surface = Some(softbuffer::Surface::new(
                &self.display,
                self.window.clone(),
            )?);
            self.peak_pixels = pixels;
        }
        self.peak_pixels = self.peak_pixels.max(pixels);
        let mut meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
        // Acquiring the back buffer can block on the compositor. Skip it
        // altogether when the image has not changed.
        let changed = self.painter.prepare(
            [size.width as usize, size.height as usize],
            output.pixels_per_point,
            &mut meshes,
            &mut output.textures_delta,
        );
        if changed {
            let surface = self.surface.as_mut().unwrap();
            surface.resize(w, h)?;
            let mut buffer = surface.buffer_mut()?;
            let age = buffer.age();
            let damage = self
                .painter
                .paint(&mut buffer, size.width as usize, meshes, age);
            self.window.pre_present_notify();
            buffer.present_with_damage(damage)?;
        }
        self.painter.free(output.textures_delta);
        self.drawn_size = Some(size);
        // A slow frame must not consume its own wait interval. Leave extra
        // idle time during expensive resizes without blocking input delivery.
        let finished = Instant::now();
        let rest =
            ((finished - started) * 4).clamp(Duration::from_millis(33), Duration::from_millis(100));
        self.next_frame = finished + rest;
        // Back off only automatic repaints that keep producing the same image.
        // Incoming samples and input use next_frame directly, bypassing this delay.
        self.unchanged_frames = if changed || has_input {
            0
        } else {
            (self.unchanged_frames + 1).min(5)
        };
        let idle = Duration::from_millis(30 << self.unchanged_frames.saturating_sub(1));
        events.set_control_flow(repaint.map_or(ControlFlow::Wait, |t| {
            ControlFlow::WaitUntil(t.max(self.next_frame).max(finished + idle))
        }));
        Ok(())
    }
}
