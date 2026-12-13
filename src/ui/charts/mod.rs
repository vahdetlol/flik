//! Paint a borrowed, immutable time window. No sampling, timers or repaint loop.
mod renderer;

use crate::history::{History, Point};
use eframe::egui::{Color32, Rect, Response, Sense, Ui, vec2};

pub struct Series<'a> {
    pub name: &'a str,
    pub color: Color32,
    pub value: &'a dyn Fn(&Point) -> Option<f32>,
    pub area: bool,
}

#[derive(Clone, Copy)]
pub enum Scale {
    Percent,
    Rate { bits: bool },
}

pub struct Chart<'a> {
    pub history: &'a History,
    pub series: &'a [Series<'a>],
    pub scale: Scale,
    pub grid: bool,
}

impl Chart<'_> {
    pub fn show(&self, ui: &mut Ui, height: f32) -> Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        if ui.is_rect_visible(rect) && rect.is_positive() {
            renderer::history(ui, rect, response, self)
        } else {
            response
        }
    }
}

pub struct PercentChart<'a> {
    pub history: &'a History,
    pub value: fn(&Point) -> Option<f32>,
    pub color: Color32,
    pub grid: bool,
}

impl PercentChart<'_> {
    pub fn show(&self, ui: &mut Ui, height: f32) -> Response {
        Chart {
            history: self.history,
            series: &[Series {
                name: "Usage",
                color: self.color,
                value: &self.value,
                area: true,
            }],
            scale: Scale::Percent,
            grid: self.grid,
        }
        .show(ui, height)
    }
}

pub const SPARKLINE_HEIGHT: f32 = 30.0;

pub fn sparkline(ui: &mut Ui, history: &History, series: Series<'_>) {
    Chart {
        history,
        series: &[series],
        scale: Scale::Percent,
        grid: false,
    }
    .show(ui, SPARKLINE_HEIGHT);
}

pub fn meter(ui: &Ui, rect: Rect, percent: Option<f32>, color: Color32) {
    if ui.is_rect_visible(rect) && rect.is_positive() {
        renderer::meter(ui, rect, percent, color);
    }
}
