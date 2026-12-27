use crate::theme::{self, colors};
use eframe::egui::{self, Align2, Color32, Stroke, Vec2};

/// Shown while files are dragged over the window.
pub fn render_dropzone_overlay(ctx: &egui::Context, is_hovering: bool, has_document: bool) {
    if !is_hovering {
        return;
    }

    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("dropzone_overlay"),
    ));
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(190));
    painter.rect_stroke(
        screen.shrink(8.0),
        8.0,
        Stroke::new(2.0_f32, colors::ACCENT),
    );
    let text = painter.layout_no_wrap(
        if has_document {
            "Drop to add pages"
        } else {
            "Drop to open"
        }
        .to_string(),
        theme::semibold(20.0),
        colors::TEXT,
    );
    // A solid plate keeps the label readable over any page.
    let plate =
        Align2::CENTER_CENTER.anchor_size(screen.center(), text.size() + Vec2::new(48.0, 28.0));
    painter.rect(
        plate,
        8.0,
        colors::LAYER,
        Stroke::new(1.0_f32, colors::BORDER),
    );
    painter.galley(plate.center() - text.size() / 2.0, text, colors::TEXT);
}
