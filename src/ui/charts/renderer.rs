use super::{Chart, Scale, Series};
use crate::ui::{components, theme};
use eframe::egui::{
    Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Response, Stroke, Ui, pos2, vec2,
};

impl Scale {
    fn label(self, value: Option<f32>) -> String {
        match self {
            Self::Percent => components::percent(value),
            Self::Rate { bits } => components::rate(value.map(f64::from), bits),
        }
    }

    fn ceiling(self, series: &[Series<'_>], history: &crate::history::History) -> f32 {
        match self {
            Self::Percent => 100.0,
            Self::Rate { .. } => {
                let mut peak = 1.0_f32;
                for line in series {
                    for v in history
                        .iter()
                        .filter_map(line.value)
                        .filter(|v| v.is_finite())
                    {
                        peak = peak.max(v);
                    }
                }
                // Round upward to reduce scale changes for small fluctuations.
                let unit = 10.0_f32.powf(peak.log10().floor());
                (peak / unit).ceil() * unit
            }
        }
    }
}

pub(super) fn history(ui: &Ui, rect: Rect, response: Response, chart: &Chart<'_>) -> Response {
    let Some(last) = chart.history.iter().next_back() else {
        return response;
    };
    let painter = ui.painter().with_clip_rect(rect);
    let grid = chart.grid && rect.height() >= 70.0 && rect.width() >= 180.0;
    let mut plot = rect.shrink(3.0);
    let span = chart.history.window().as_secs_f32();
    let max = chart.scale.ceiling(chart.series, chart.history);
    if grid {
        plot.min.x += match chart.scale {
            Scale::Percent => 51.0,
            Scale::Rate { .. } => 107.0,
        };
        plot.min.y += 5.0;
        plot.max.y -= 19.0;
        axes(&painter, plot, span, max, chart.scale);
    }
    if !plot.is_positive() {
        return response;
    }
    let age =
        |p: &crate::history::Point| last.sampled_at.duration_since(p.sampled_at).as_secs_f32();
    let x = |p: &crate::history::Point| plot.right() - plot.width() * age(p) / span;
    let y = |v: f32| plot.bottom() - plot.height() * (v / max).clamp(0.0, 1.0);
    let pixel = painter.pixels_per_point();
    let mut any_reading = false;
    let reserve = chart
        .history
        .iter()
        .len()
        .min((plot.width() * pixel) as usize + 1);
    for line in chart.series {
        let mut path = Vec::new();
        let mut first_run = true;
        let mut bucket: Option<Bucket> = None;
        for point in chart.history.iter() {
            let Some(v) = (line.value)(point).filter(|v| v.is_finite()) else {
                if let Some(b) = bucket.take() {
                    b.append(&mut path);
                    draw(&painter, plot, line, std::mem::take(&mut path));
                }
                continue;
            };
            if first_run {
                first_run = false;
                path.reserve(reserve);
            }
            any_reading = true;
            let pos = pos2(x(point), y(v));
            let column = (pos.x * pixel).floor() as i32;
            if let Some(b) = &mut bucket {
                if b.column == column {
                    b.push(pos);
                    continue;
                }
                b.append(&mut path);
            }
            bucket = Some(Bucket::new(column, pos));
        }
        if let Some(b) = bucket {
            b.append(&mut path);
            draw(&painter, plot, line, path);
        }
    }
    if !any_reading {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            components::MISSING,
            FontId::monospace(theme::SMALL),
            theme::palette().muted,
        );
    }
    let Some(pointer) = response.hover_pos().filter(|p| plot.contains(*p)) else {
        return response;
    };
    // Snap to the original sample, never to a reduced or interpolated value.
    let seconds = (plot.right() - pointer.x) * span / plot.width();
    let Some(point) = chart.history.nearest(seconds) else {
        return response;
    };
    if pointer.x + 4.0 < x(point)
        && chart
            .history
            .iter()
            .next()
            .is_some_and(|p| p.sampled_at == point.sampled_at)
    {
        return response;
    }
    let stroke = Stroke::new(1.0, theme::palette().muted);
    painter.vline(x(point), plot.y_range(), stroke);
    painter.hline(plot.x_range(), pointer.y, stroke);
    for line in chart.series {
        if let Some(v) = (line.value)(point).filter(|v| v.is_finite()) {
            painter.circle_filled(pos2(x(point), y(v)), 3.0, line.color);
        }
    }
    response.on_hover_ui_at_pointer(|ui| {
        ui.small(format!("{:.2} s before latest", age(point)));
        for line in chart.series {
            let v = (line.value)(point).filter(|v| v.is_finite());
            ui.colored_label(
                line.color,
                format!("{}  {}", line.name, chart.scale.label(v)),
            );
        }
    })
}

fn axes(painter: &Painter, plot: Rect, span: f32, max: f32, scale: Scale) {
    let grid = Stroke::new(1.0, theme::palette().track);
    let font = FontId::monospace(theme::SMALL);
    for i in 0..=4 {
        let f = i as f32 / 4.0;
        let y = plot.bottom() - plot.height() * f;
        painter.hline(plot.x_range(), y, grid);
        if i % 2 == 0 {
            painter.text(
                pos2(plot.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                scale.label(Some(max * f)),
                font.clone(),
                theme::palette().muted,
            );
        }
    }
    let ticks = (plot.width() / 76.0).clamp(1.0, 6.0) as usize;
    for i in 0..=ticks {
        let f = i as f32 / ticks as f32;
        let x = plot.right() - plot.width() * f;
        painter.vline(x, plot.y_range(), grid);
        let align = if i == 0 {
            Align2::RIGHT_TOP
        } else if i == ticks {
            Align2::LEFT_TOP
        } else {
            Align2::CENTER_TOP
        };
        painter.text(
            pos2(x, plot.bottom() + 3.0),
            align,
            if i == 0 {
                String::from("0s")
            } else {
                format!("−{:.0}s", span * f)
            },
            font.clone(),
            theme::palette().muted,
        );
    }
}

// Keep endpoints and both extrema in chronological order for each physical pixel.
// A gap flushes even a partially populated bucket so lines never cross missing data.
struct Bucket {
    column: i32,
    first: Pos2,
    low: Pos2,
    high: Pos2,
    last: Pos2,
}

impl Bucket {
    fn new(column: i32, p: Pos2) -> Self {
        Self {
            column,
            first: p,
            low: p,
            high: p,
            last: p,
        }
    }

    fn push(&mut self, p: Pos2) {
        if p.y < self.low.y {
            self.low = p;
        }
        if p.y > self.high.y {
            self.high = p;
        }
        self.last = p;
    }

    fn append(&self, path: &mut Vec<Pos2>) {
        let (a, b) = if self.low.x <= self.high.x {
            (self.low, self.high)
        } else {
            (self.high, self.low)
        };
        for p in [self.first, a, b, self.last] {
            if path.last() != Some(&p) {
                path.push(p);
            }
        }
    }
}

fn draw(painter: &Painter, plot: Rect, line: &Series<'_>, path: Vec<Pos2>) {
    if path.len() == 1 {
        painter.circle_filled(path[0], 2.0, line.color);
        return;
    }
    if line.area {
        let top = line.color.gamma_multiply(0.26);
        let bottom = line.color.gamma_multiply(0.035);
        let mut mesh = Mesh::default();
        mesh.vertices.reserve(path.len() * 2);
        mesh.indices.reserve((path.len() - 1) * 6);
        for &p in &path {
            let i = mesh.vertices.len() as u32;
            mesh.colored_vertex(p, top);
            mesh.colored_vertex(pos2(p.x, plot.bottom()), bottom);
            if i > 0 {
                mesh.add_triangle(i - 2, i - 1, i);
                mesh.add_triangle(i, i - 1, i + 1);
            }
        }
        painter.add(mesh);
    }
    painter.line(
        path,
        Stroke::new(if plot.height() < 40.0 { 1.4 } else { 2.0 }, line.color),
    );
}

pub(super) fn meter(ui: &Ui, rect: Rect, percent: Option<f32>, color: Color32) {
    let Some(percent) = percent else { return };
    ui.painter().rect_filled(rect, 2, theme::palette().track);
    let width = rect.width() * percent.clamp(0.0, 100.0) / 100.0;
    if width > 0.0 {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(width, rect.height())),
            2,
            color,
        );
    }
}
