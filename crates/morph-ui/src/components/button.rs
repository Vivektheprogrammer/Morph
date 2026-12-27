//! Flat command buttons: no resting background, a quiet fill on hover.

use crate::icons;
use crate::theme::colors;
use eframe::egui::{Align2, Color32, FontId, Rect, Response, Sense, Stroke, Ui, Vec2};

const HEIGHT: f32 = 32.0;
const ICON_SIZE: f32 = 15.0;

fn label_width(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
    })
}

/// An icon, optionally followed by a label. `toggled` marks an open panel.
pub fn command(
    ui: &mut Ui,
    glyph: char,
    label: Option<&str>,
    tooltip: &str,
    enabled: bool,
    toggled: bool,
) -> Response {
    let font = FontId::proportional(13.5);
    let text_width = label.map_or(0.0, |t| label_width(ui, t, &font));
    let width = match label {
        Some(_) => text_width + ICON_SIZE + 28.0,
        None => HEIGHT + 2.0,
    };
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, HEIGHT), sense);

    let fill = if enabled && response.is_pointer_button_down_on() {
        colors::PRESSED
    } else if enabled && response.hovered() {
        colors::HOVER
    } else if toggled {
        colors::CONTROL
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 4.0, fill);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect, 4.0, Stroke::new(1.5_f32, colors::TEXT));
    }

    let color = if enabled {
        colors::TEXT
    } else {
        colors::TEXT_DISABLED
    };
    let icon_x = match label {
        Some(_) => rect.left() + 10.0 + ICON_SIZE / 2.0,
        None => rect.center().x,
    };
    icons::paint(
        ui.painter(),
        eframe::egui::pos2(icon_x, rect.center().y),
        glyph,
        ICON_SIZE,
        color,
    );
    if let Some(text) = label {
        ui.painter().text(
            eframe::egui::pos2(rect.left() + 18.0 + ICON_SIZE, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            font,
            color,
        );
    }
    response.on_hover_text(tooltip)
}

/// The one filled button: the primary action of a surface.
pub fn accent(ui: &mut Ui, label: &str, enabled: bool, min_width: f32) -> Response {
    let font = crate::theme::semibold(13.5);
    let width = (label_width(ui, label, &font) + 32.0).max(min_width);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response): (Rect, Response) =
        ui.allocate_exact_size(Vec2::new(width, HEIGHT), sense);

    let (fill, color) = if !enabled {
        (colors::CONTROL, colors::TEXT_DISABLED)
    } else if response.hovered() {
        (colors::ACCENT_HOVER, colors::ON_ACCENT)
    } else {
        (colors::ACCENT, colors::ON_ACCENT)
    };
    ui.painter().rect_filled(rect, 4.0, fill);
    if response.has_focus() {
        ui.painter()
            .rect_stroke(rect.expand(2.0), 6.0, Stroke::new(1.5_f32, colors::TEXT));
    }
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, color);
    response
}
