use super::navigation::Page;
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, vec2};

/// All navigation symbols share a 16 pt canvas. No icon font or texture lookup.
pub fn page(p: &Painter, center: Pos2, page: Page, color: Color32) {
    let at = |x: f32, y: f32| center + vec2(x - 8.0, y - 8.0);
    let pen = Stroke::new(1.4, color);
    let line = |x, y, x2, y2| {
        p.line_segment([at(x, y), at(x2, y2)], pen);
    };
    let outline = |x, y, w, h| {
        p.rect_stroke(
            Rect::from_min_size(at(x, y), vec2(w, h)),
            1,
            pen,
            StrokeKind::Middle,
        );
    };
    match page {
        Page::Overview => {
            for x in [2.0, 9.5] {
                for y in [2.0, 9.5] {
                    outline(x, y, 4.5, 4.5);
                }
            }
        }
        Page::Cpu => {
            outline(3.0, 3.0, 10.0, 10.0);
            outline(6.0, 6.0, 4.0, 4.0);
            for i in [5.5, 10.5] {
                line(i, 1.0, i, 3.0);
                line(i, 13.0, i, 15.0);
                line(1.0, i, 3.0, i);
                line(13.0, i, 15.0, i);
            }
        }
        Page::Memory => {
            outline(1.0, 4.0, 14.0, 7.0);
            for i in [4.0, 8.0, 12.0] {
                line(i, 6.0, i, 9.0);
                line(i, 11.0, i, 13.0);
            }
        }
        Page::Gpu => {
            outline(1.0, 2.0, 14.0, 10.0);
            line(8.0, 12.0, 8.0, 14.5);
            line(4.0, 14.5, 12.0, 14.5);
        }
        Page::Disks => {
            outline(1.5, 8.0, 13.0, 5.5);
            line(1.5, 8.0, 4.0, 2.5);
            line(4.0, 2.5, 12.0, 2.5);
            line(12.0, 2.5, 14.5, 8.0);
            line(10.0, 10.7, 12.5, 10.7);
        }
        Page::Network => {
            line(4.5, 14.0, 4.5, 2.0);
            line(1.5, 5.0, 4.5, 2.0);
            line(7.5, 5.0, 4.5, 2.0);
            line(11.5, 2.0, 11.5, 14.0);
            line(8.5, 11.0, 11.5, 14.0);
            line(14.5, 11.0, 11.5, 14.0);
        }
        Page::Processes => {
            for y in [3.0, 8.0, 13.0] {
                line(1.5, y, 3.5, y);
                line(6.0, y, 14.5, y);
            }
        }
        Page::Sensors => {
            line(6.0, 10.0, 6.0, 3.0);
            line(6.0, 3.0, 9.0, 3.0);
            line(9.0, 3.0, 9.0, 10.0);
            p.circle_filled(at(7.5, 11.5), 3.0, color);
            for y in [3.0, 6.0, 9.0] {
                line(11.5, y, 13.5, y);
            }
        }
        Page::System => {
            p.circle_stroke(center, 6.5, pen);
            p.circle_filled(at(8.0, 5.0), 1.0, color);
            line(8.0, 7.5, 8.0, 11.5);
        }
        Page::Containers => {
            for (x, y) in [(5.0, 2.0), (1.5, 9.0), (8.5, 9.0)] {
                outline(x, y, 6.0, 5.0);
            }
        }
        Page::Settings => {
            for (x, y) in [(5.0, 4.5), (11.0, 11.5)] {
                line(1.0, y, x - 2.0, y);
                line(x + 2.0, y, 15.0, y);
                p.circle_stroke(at(x, y), 2.0, pen);
            }
        }
    }
}

pub fn playback(p: &Painter, center: Pos2, paused: bool, color: Color32) {
    if paused {
        p.add(Shape::convex_polygon(
            vec![
                center + vec2(-4.0, -6.0),
                center + vec2(6.0, 0.0),
                center + vec2(-4.0, 6.0),
            ],
            color,
            Stroke::NONE,
        ));
    } else {
        for dx in [-3.0, 3.0] {
            p.rect_filled(
                Rect::from_center_size(center + vec2(dx, 0.0), vec2(2.5, 12.0)),
                1,
                color,
            );
        }
    }
}
