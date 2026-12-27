//! Status bar: where you are on the left, zoom on the right.

use crate::components::button;
use crate::icons;
use crate::theme::colors;
use eframe::egui::{self, Align, Layout, RichText, Ui, Vec2};

#[derive(Default)]
pub struct ZoomAction {
    pub delta: f32,
    pub reset: bool,
    pub fit_page: bool,
    pub fit_width: bool,
}

pub fn render_bottom_bar(
    ui: &mut Ui,
    status_message: &str,
    is_error: bool,
    total_pages: usize,
    selected_idx: Option<usize>,
    zoom_level: f32,
    is_loading: bool,
) -> ZoomAction {
    let mut zoom = ZoomAction::default();

    ui.horizontal(|ui| {
        ui.set_height(32.0);
        ui.spacing_mut().item_spacing = Vec2::new(16.0, 0.0);
        let text = |s: String| RichText::new(s).size(12.5).color(colors::TEXT_SECONDARY);

        if total_pages > 0 {
            ui.label(text(match selected_idx {
                Some(idx) => format!("Page {} of {}", idx + 1, total_pages),
                None => format!("{} pages", total_pages),
            }));
        }

        if is_loading {
            ui.spinner();
            ui.label(text("Opening…".to_string()));
        } else if is_error {
            ui.label(text(status_message.to_string()).color(colors::ERROR));
        } else {
            ui.label(text(status_message.to_string()).color(colors::TEXT_TERTIARY));
        }

        if total_pages == 0 {
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
            zoom.fit_width = button::command(
                ui,
                icons::FIT,
                Some("Fit width"),
                "Fit the page to the window width",
                true,
                false,
            )
            .clicked();

            if button::command(ui, icons::ADD, None, "Zoom in (Ctrl+scroll)", true, false).clicked()
            {
                zoom.delta = 0.15;
            }
            zoom.reset = ui
                .add_sized(
                    Vec2::new(52.0, 28.0),
                    egui::Button::new(text(format!("{:.0}%", zoom_level * 100.0))).frame(false),
                )
                .on_hover_text("Reset to 100%")
                .clicked();
            if button::command(
                ui,
                icons::REMOVE,
                None,
                "Zoom out (Ctrl+scroll)",
                true,
                false,
            )
            .clicked()
            {
                zoom.delta = -0.15;
            }
        });
    });

    zoom
}
