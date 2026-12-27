use crate::components::button;
use crate::theme::{self, colors};
use eframe::egui::{RichText, Ui};
use std::path::PathBuf;

pub fn render_empty_state(ui: &mut Ui) -> Option<Vec<PathBuf>> {
    let mut picked = None;

    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.5 - 70.0).max(0.0));
        ui.label(
            RichText::new("Open a file to get started")
                .font(theme::semibold(20.0))
                .color(colors::TEXT),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Or drop PDF, JPEG, PNG, WebP or BMP files anywhere in this window.")
                .color(colors::TEXT_TERTIARY),
        );
        ui.add_space(16.0);
        if button::accent(ui, "Open files", true, 140.0).clicked() {
            picked = pick_files();
        }
    });

    picked
}

/// The file chooser shared by every "open" and "add pages" command.
pub fn pick_files() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .add_filter(
            "Supported Files",
            &["pdf", "png", "jpg", "jpeg", "webp", "bmp"],
        )
        .pick_files()
}
