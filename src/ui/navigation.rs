use super::i18n::{tr, turkish};
use super::{icons, theme::*};
use crate::{config::Config, sampling::Update};
use egui::{
    Align, Align2, FontId, Frame, Key, Layout, Margin, Modifiers, Panel, Response, RichText, Role,
    Sense, Stroke, StrokeKind, Ui, WidgetInfo, vec2,
};

pub use crate::config::Page;

impl Page {
    pub const TABS: [(Self, Key); 11] = [
        (Self::Overview, Key::Num1),
        (Self::Cpu, Key::Num2),
        (Self::Memory, Key::Num3),
        (Self::Gpu, Key::Num4),
        (Self::Disks, Key::Num5),
        (Self::Network, Key::Num6),
        (Self::Processes, Key::Num7),
        (Self::Sensors, Key::Num9),
        (Self::System, Key::Num0),
        (Self::Containers, Key::D),
        (Self::Settings, Key::Num8),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => tr("Overview"),
            Self::Cpu => "CPU",
            Self::Memory => tr("Memory"),
            Self::Gpu => "GPU",
            Self::Disks => tr("Disks"),
            Self::Network => tr("Network"),
            Self::Processes => tr("Processes"),
            Self::Sensors => tr("Sensors"),
            Self::System => tr("System"),
            Self::Containers => tr("Containers"),
            Self::Settings => tr("Settings"),
        }
    }
}

pub fn toolbar(ui: &mut Ui, page: &mut Page, paused: &mut bool, logo: egui::TextureId) {
    ui.ctx().input_mut(|input| {
        if input.consume_key(Modifiers::CTRL, Key::Comma) {
            *page = Page::Settings;
        }
        let backward = input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
        if backward || input.consume_key(Modifiers::CTRL, Key::Tab) {
            let n = Page::TABS.len();
            let current = Page::TABS
                .iter()
                .position(|(tab, _)| *tab == *page)
                .unwrap();
            *page = Page::TABS[(current + if backward { n - 1 } else { 1 }) % n].0;
        }
        for (tab, key) in Page::TABS {
            if input.consume_key(Modifiers::ALT, key) {
                *page = tab;
            }
        }
        if input.consume_key(Modifiers::CTRL, Key::P) {
            *paused = !*paused;
        }
    });
    Panel::top("toolbar")
        .exact_size(if ui.available_height() < 440.0 {
            36.0
        } else {
            46.0
        })
        .frame(
            Frame::new()
                .fill(palette().bar)
                .inner_margin(Margin::symmetric(6, 0)),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let width = ui.available_width();
                if width >= 410.0 {
                    brand(ui, width >= 570.0, logo);
                }
                let font = FontId::proportional(BODY);
                let labels = Page::TABS.map(|(tab, _)| {
                    ui.painter()
                        .layout_no_wrap(tab.label().into(), font.clone(), palette().text)
                });
                let label_space: f32 = labels.iter().map(|g| g.size().x + 20.0).sum();
                let available = ui.available_width();
                let tabs = Page::TABS.len() as f32;
                let full = available >= label_space + tabs * 23.0 + 44.0;
                let names = available >= label_space + 44.0;
                let longest = labels.iter().map(|g| g.size().x).fold(0.0, f32::max);
                let show_active = !names && available >= tabs * 30.0 + longest + 43.0;
                let slot = if show_active {
                    (available - longest - 43.0) / tabs
                } else {
                    available / (tabs + 1.0)
                }
                .min(38.0);
                let current = *page;
                for ((tab, key), label) in Page::TABS.into_iter().zip(labels) {
                    let selected = current == tab;
                    let icon = full || !names;
                    let text = names || (selected && show_active);
                    let w = if text {
                        label.size().x + 20.0 + if icon { 23.0 } else { 0.0 }
                    } else {
                        slot
                    };
                    if tab == Page::Settings {
                        ui.add_space((ui.available_width() - w - slot).max(0.0));
                    }
                    let response = target(ui, w, selected);
                    response.widget_info(|| {
                        WidgetInfo::selected(Role::Tab, true, selected, tab.label())
                    });
                    let color = if selected {
                        palette().accent
                    } else if response.hovered() {
                        palette().text
                    } else {
                        palette().label
                    };
                    let center = response.rect.center();
                    if icon {
                        let x = if text {
                            response.rect.left() + 18.0
                        } else {
                            center.x
                        };
                        icons::page(ui.painter(), egui::pos2(x, center.y), tab, color);
                    }
                    if text {
                        let offset = if icon { 11.5 } else { 0.0 };
                        let pos = center + vec2(offset, 0.0) - label.size() * 0.5;
                        ui.painter()
                            .galley_with_override_text_color(pos, label, color);
                    }
                    if response
                        .on_hover_ui(|ui| {
                            ui.label(format!("{}   Alt+{}", tab.label(), key.name()));
                        })
                        .clicked()
                    {
                        *page = tab;
                    }
                }
                let response = target(ui, slot, false);
                let action = if *paused {
                    tr("Resume display")
                } else {
                    tr("Pause display")
                };
                response.widget_info(|| WidgetInfo::labeled(Role::Button, true, action));
                icons::playback(
                    ui.painter(),
                    response.rect.center(),
                    *paused,
                    if *paused {
                        palette().warning
                    } else {
                        palette().label
                    },
                );
                if response
                    .on_hover_ui(|ui| {
                        ui.label(format!("{action}   Ctrl+P"));
                    })
                    .clicked()
                {
                    *paused = !*paused;
                }
            });
        });
}

fn brand(ui: &mut Ui, wordmark: bool, logo: egui::TextureId) {
    let (_, rect) = ui.allocate_space(vec2(if wordmark { 85.0 } else { 40.0 }, 32.0));
    let start = rect.left_center() + vec2(5.0, 0.0);
    ui.painter().image(
        logo,
        egui::Rect::from_center_size(start + vec2(14.0, 0.0), vec2(28.0, 28.0)),
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
    if wordmark {
        ui.painter().text(
            start + vec2(34.0, 0.0),
            Align2::LEFT_CENTER,
            "Flik",
            FontId::proportional(19.0),
            palette().text,
        );
        ui.painter().vline(
            rect.right() - 6.0,
            rect.shrink(6.0).y_range(),
            Stroke::new(1.0, palette().rule),
        );
    }
}

fn target(ui: &mut Ui, width: f32, selected: bool) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, ui.available_height()), Sense::click());
    let inner = rect.shrink2(vec2(2.0, 7.0));
    if response.hovered() || response.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(inner, 4, ui.style().interact(&response).bg_fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            inner,
            4,
            Stroke::new(1.0, palette().accent),
            StrokeKind::Inside,
        );
    }
    if selected {
        ui.painter().hline(
            rect.shrink(8.0).x_range(),
            rect.bottom() - 1.0,
            Stroke::new(2.0, palette().accent),
        );
    }
    response
}

pub fn status(
    ui: &mut Ui,
    config: &Config,
    latest: Option<&Update>,
    paused: bool,
    page: Page,
    settings_error: Option<&str>,
) {
    Panel::bottom("status")
        .exact_size(28.0)
        .frame(
            Frame::new()
                .fill(palette().bar)
                .inner_margin(Margin::symmetric(12, 0)),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                let width = ui.available_width();
                let (state, color) = if paused {
                    (tr("Paused"), palette().warning)
                } else if latest.is_some() {
                    (tr("Live"), palette().accent)
                } else {
                    (tr("Waiting"), palette().muted)
                };
                let (_, dot) = ui.allocate_space(vec2(7.0, 7.0));
                ui.painter().circle_filled(dot.center(), 3.0, color);
                ui.label(RichText::new(state).size(SMALL).color(color));
                if let Some(error) = settings_error {
                    ui.colored_label(palette().warning, tr("Settings error"))
                        .on_hover_text(error);
                } else if width < 430.0 {
                    ui.small(page.label());
                }
                if let Some(update) = latest {
                    let count = update.snapshot.errors().count();
                    if count > 0 {
                        ui.label(
                            RichText::new(if turkish() {
                                format!("{count} hata")
                            } else {
                                format!("{count} failed")
                            })
                            .size(SMALL)
                            .color(palette().error),
                        )
                        .on_hover_ui(|ui| {
                            let names = update
                                .snapshot
                                .errors()
                                .map(|(name, _)| name)
                                .collect::<Vec<_>>();
                            ui.label(format!(
                                "{} {}",
                                if turkish() {
                                    "Okunamadı"
                                } else {
                                    "Could not read"
                                },
                                names.join(", ")
                            ));
                        });
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if width >= 580.0 {
                        let n = latest.map_or(0, |u| u.history.iter().len());
                        ui.small(format!(
                            "{}   {n} / {}",
                            if turkish() { "Geçmiş" } else { "History" },
                            config.history_capacity
                        ));
                        ui.separator();
                    }
                    if width >= 380.0 {
                        ui.small(format!(
                            "{}   {} s",
                            if turkish() { "Aralık" } else { "Interval" },
                            config.refresh_interval.as_secs_f64()
                        ));
                    }
                });
            });
        });
}
