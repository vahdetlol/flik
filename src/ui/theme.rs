use crate::config::{Preferences, Theme};
use egui::{Color32, FontId, Stroke, TextStyle, vec2};
use std::cell::Cell;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub canvas: Color32,
    pub bar: Color32,
    pub track: Color32,
    pub rule: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub text: Color32,
    pub label: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub cpu: Color32,
    pub memory: Color32,
    pub gpu: Color32,
    pub warning: Color32,
    pub error: Color32,
    light: bool,
}

const DARK: Palette = Palette {
    canvas: Color32::from_rgb(20, 23, 28),
    bar: Color32::from_rgb(27, 31, 37),
    track: Color32::from_rgb(40, 46, 54),
    rule: Color32::from_rgb(53, 60, 70),
    hover: Color32::from_rgb(47, 55, 65),
    selected: Color32::from_rgb(34, 64, 63),
    text: Color32::from_rgb(231, 236, 242),
    label: Color32::from_rgb(185, 195, 207),
    muted: Color32::from_rgb(146, 158, 173),
    accent: Color32::from_rgb(105, 218, 187),
    cpu: Color32::from_rgb(105, 218, 187),
    memory: Color32::from_rgb(126, 184, 252),
    gpu: Color32::from_rgb(192, 162, 247),
    warning: Color32::from_rgb(240, 188, 113),
    error: Color32::from_rgb(255, 143, 142),
    light: false,
};

// One UI thread paints the native window, its popups and painter primitives.
thread_local! {
    static ACTIVE: Cell<Palette> = const { Cell::new(DARK) };
}

pub fn palette() -> Palette {
    ACTIVE.get()
}

fn rgb([r, g, b]: [u8; 3]) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn resolve(ctx: &egui::Context, prefs: &Preferences) -> Palette {
    let theme = match prefs.theme {
        Theme::System if ctx.system_theme() == Some(egui::Theme::Light) => Theme::Light,
        other => other,
    };
    let [bg, fg, accent, memory, gpu] = match theme {
        Theme::Dark | Theme::System => return DARK,
        Theme::Black => {
            return Palette {
                canvas: Color32::BLACK,
                bar: Color32::BLACK,
                track: Color32::from_gray(28),
                rule: Color32::from_gray(50),
                hover: Color32::from_gray(40),
                selected: Color32::from_rgb(23, 48, 41),
                ..DARK
            };
        }
        Theme::Light => [
            [246, 248, 251],
            [28, 36, 49],
            [0, 113, 93],
            [29, 91, 170],
            [115, 68, 174],
        ],
        Theme::Catppuccin => [
            [30, 30, 46],
            [205, 214, 244],
            [166, 227, 161],
            [137, 180, 250],
            [203, 166, 247],
        ],
        Theme::Nord => [
            [46, 52, 64],
            [236, 239, 244],
            [143, 188, 187],
            [136, 192, 208],
            [180, 142, 173],
        ],
        Theme::Gruvbox => [
            [40, 40, 40],
            [235, 219, 178],
            [184, 187, 38],
            [131, 165, 152],
            [211, 134, 155],
        ],
        Theme::Custom => [
            prefs.background,
            prefs.foreground,
            prefs.accent,
            prefs.memory_color,
            prefs.gpu_color,
        ],
    };
    let light = u32::from(bg[0]) * 299 + u32::from(bg[1]) * 587 + u32::from(bg[2]) * 114 > 128000;
    let (canvas, text, accent) = (rgb(bg), rgb(fg), rgb(accent));
    let shade = |t| canvas.lerp_to_gamma(text, t);
    Palette {
        canvas,
        text,
        accent,
        light,
        cpu: accent,
        memory: rgb(memory),
        gpu: rgb(gpu),
        bar: shade(0.045),
        track: shade(0.105),
        rule: shade(0.18),
        hover: shade(0.15),
        selected: canvas.lerp_to_gamma(accent, 0.22),
        label: shade(0.84),
        muted: shade(0.67),
        warning: if theme == Theme::Custom {
            rgb(prefs.warning_color)
        } else if light {
            rgb([148, 85, 0])
        } else {
            DARK.warning
        },
        error: if theme == Theme::Custom {
            rgb(prefs.error_color)
        } else if light {
            rgb([176, 38, 46])
        } else {
            DARK.error
        },
    }
}

pub const SMALL: f32 = 12.0;
pub const BODY: f32 = 14.0;
pub const NUMBER: f32 = 13.0;
pub const TITLE: f32 = 17.0;
pub const READING: f32 = 21.0;
pub const GAP: f32 = 8.0;
pub const GUTTER: f32 = 16.0;
pub const TWO_COLUMNS: f32 = 760.0;

pub fn install_theme(ctx: &egui::Context, prefs: &Preferences) -> Palette {
    let colors = resolve(ctx, prefs);
    ACTIVE.set(colors);
    ctx.set_theme(if colors.light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.global_style_mut(|style| {
        for (key, font) in [
            (TextStyle::Body, FontId::proportional(BODY)),
            (TextStyle::Button, FontId::proportional(BODY)),
            (TextStyle::Small, FontId::proportional(SMALL)),
            (TextStyle::Monospace, FontId::monospace(NUMBER)),
            (TextStyle::Heading, FontId::proportional(TITLE)),
        ] {
            style.text_styles.insert(key, font);
        }
        style.spacing.item_spacing = vec2(GAP, 4.0);
        style.spacing.button_padding = vec2(9.0, 4.0);
        style.spacing.interact_size.y = 22.0;
        let v = &mut style.visuals;
        v.panel_fill = colors.canvas;
        v.window_fill = colors.bar;
        v.extreme_bg_color = colors.canvas;
        v.faint_bg_color = colors.bar;
        v.window_stroke = Stroke::new(1.0, colors.rule);
        v.weak_text_color = Some(colors.muted);
        v.warn_fg_color = colors.warning;
        v.error_fg_color = colors.error;
        v.hyperlink_color = colors.accent;
        v.selection.bg_fill = colors.selected;
        v.selection.stroke = Stroke::new(1.5, colors.accent);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, colors.rule);
        w.noninteractive.fg_stroke.color = colors.text;
        for (widget, bg, fg) in [
            (&mut w.inactive, colors.track, colors.label),
            (&mut w.hovered, colors.hover, colors.text),
            (&mut w.active, colors.selected, colors.accent),
            (&mut w.open, colors.selected, colors.text),
        ] {
            widget.weak_bg_fill = bg;
            widget.bg_fill = bg;
            widget.fg_stroke.color = fg;
            widget.bg_stroke = Stroke::NONE;
            widget.corner_radius = 4.into();
            widget.expansion = 0.0;
        }
        w.active.bg_stroke = Stroke::new(1.0, colors.accent);
    });
    colors
}
