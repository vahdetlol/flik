//! Single-window egui integration. Worker events and egui deadlines wake the
//! event loop, so a static window needs no polling or graphics driver context.
mod damage;
mod raster;

use crate::ui::App;
use egui::{Context, ViewportBuilder, ViewportId};
use egui_winit::winit::{
    application::ApplicationHandler,
    event::{StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle},
    window::{Window, WindowId},
};
use std::{
    error::Error,
    num::NonZeroU32,
    rc::Rc,
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn run(events: EventLoop<()>, ctx: Context, app: App, size: [u32; 2]) -> Result<()> {
    let mut desktop = Desktop {
        ctx,
        app,
        size,
        view: None,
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
    error: Option<Box<dyn Error>>,
}

impl ApplicationHandler for Desktop {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.view.is_none() {
            match View::new(events, &self.ctx, self.size) {
                Ok(view) => self.view = Some(view),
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

    fn user_event(&mut self, _: &ActiveEventLoop, (): ()) {
        if let Some(view) = &mut self.view {
            view.request_redraw();
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(view) = &mut self.view else { return };
        if view.window.id() != id {
            return;
        }
        let response = view.input.on_window_event(&view.window, &event);
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => events.exit(),
            WindowEvent::Occluded(hidden) => {
                view.occluded = hidden;
                self.app.set_hidden(hidden);
                if hidden {
                    view.surface = None;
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
            }
            _ if response.repaint => view.request_redraw(),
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
}

impl View {
    fn new(events: &ActiveEventLoop, ctx: &Context, size: [u32; 2]) -> Result<Self> {
        let builder = ViewportBuilder::default()
            .with_title("Flik")
            .with_app_id("flik")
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
        })
    }

    fn request_redraw(&mut self) {
        if !self.occluded && !self.redraw_requested {
            self.redraw_requested = true;
            self.window.request_redraw();
        }
    }

    fn draw(&mut self, events: &ActiveEventLoop, ctx: &Context, app: &mut App) -> Result<()> {
        let requested = std::mem::take(&mut self.redraw_requested);
        let size = self.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        let info = self
            .input
            .egui_input_mut()
            .viewports
            .entry(ViewportId::ROOT)
            .or_default();
        egui_winit::update_viewport_info(info, ctx, &self.window, false);
        let input = self.input.take_egui_input(&self.window);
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
        if changed || !requested {
            let surface = self.surface.as_mut().unwrap();
            surface.resize(w, h)?;
            let mut buffer = surface.buffer_mut()?;
            let age = buffer.age();
            let damage = self
                .painter
                .paint(&mut buffer, size.width as usize, meshes, age);
            self.window.pre_present_notify();
            if !requested && age == 1 {
                buffer.present()?;
            } else {
                buffer.present_with_damage(damage)?;
            }
        }
        self.painter.free(output.textures_delta);
        events.set_control_flow(repaint.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
        Ok(())
    }
}
