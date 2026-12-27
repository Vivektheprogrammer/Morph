//! Notifications in the bottom-right corner. Only saves and failures appear
//! here; routine edits are reported in the status bar.

use crate::icons;
use crate::theme::{self, colors};
use eframe::egui::{self, Align, Frame, Layout, Margin, RichText, Stroke, Vec2};
use std::path::PathBuf;

const WIDTH: f32 = 340.0;
const LIFETIME: f64 = 6.0;
const FADE_IN: f64 = 0.15;

struct Toast {
    id: u64,
    title: String,
    detail: String,
    /// The saved file, offered with "Open" and "Show in folder".
    file: Option<PathBuf>,
    failed: bool,
    created_at: f64,
    /// Seconds left; failures stay until dismissed.
    remaining: Option<f64>,
}

#[derive(Default)]
pub struct ToastManager {
    toasts: Vec<Toast>,
    next_id: u64,
}

impl ToastManager {
    pub fn saved(&mut self, file: PathBuf, detail: String, now: f64) {
        let title = file
            .file_name()
            .map(|n| format!("Saved {}", n.to_string_lossy()))
            .unwrap_or_else(|| "Saved".to_string());
        self.push(title, detail, Some(file), false, now);
    }

    pub fn error(&mut self, title: &str, detail: &str, now: f64) {
        self.push(title.to_string(), detail.to_string(), None, true, now);
    }

    fn push(
        &mut self,
        title: String,
        detail: String,
        file: Option<PathBuf>,
        failed: bool,
        now: f64,
    ) {
        self.next_id += 1;
        self.toasts.push(Toast {
            id: self.next_id,
            title,
            detail,
            file,
            failed,
            created_at: now,
            remaining: (!failed).then_some(LIFETIME),
        });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    pub fn render(&mut self, ctx: &egui::Context) {
        let (now, dt) = ctx.input(|i| (i.time, f64::from(i.stable_dt.min(0.1))));
        let mut bottom = 40.0;
        let mut dismissed = Vec::new();

        for toast in self.toasts.iter_mut().rev() {
            let opacity = ((now - toast.created_at) / FADE_IN).clamp(0.0, 1.0) as f32;
            let response = egui::Area::new(egui::Id::new(("toast", toast.id)))
                .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -bottom))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    ui.set_opacity(opacity);
                    Frame::none()
                        .fill(colors::LAYER)
                        .stroke(Stroke::new(1.0_f32, colors::BORDER))
                        .shadow(theme::flyout_shadow())
                        .rounding(8.0)
                        .inner_margin(Margin::same(12.0))
                        .show(ui, |ui| {
                            ui.set_width(WIDTH - 24.0);
                            if draw(ui, toast) {
                                dismissed.push(toast.id);
                            }
                        });
                })
                .response;
            bottom += response.rect.height() + 8.0;

            // Hovering holds a notification open so its buttons can be used.
            if let Some(remaining) = &mut toast.remaining {
                if !response.contains_pointer() {
                    *remaining -= dt;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            if now - toast.created_at < FADE_IN {
                ctx.request_repaint();
            }
        }

        self.toasts
            .retain(|t| !dismissed.contains(&t.id) && t.remaining.is_none_or(|r| r > 0.0));
    }
}

/// Draws one notification. Returns true once the user is done with it.
fn draw(ui: &mut egui::Ui, toast: &Toast) -> bool {
    let mut done = false;
    ui.horizontal_top(|ui| {
        let (icon_rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 20.0), egui::Sense::hover());
        let (glyph, color) = if toast.failed {
            (icons::FAILED, colors::ERROR)
        } else {
            (icons::COMPLETED, colors::SUCCESS)
        };
        icons::paint(ui.painter(), icon_rect.center(), glyph, 16.0, color);
        ui.add_space(4.0);

        ui.vertical(|ui| {
            ui.set_width(WIDTH - 24.0 - 58.0);
            ui.add(
                egui::Label::new(
                    RichText::new(&toast.title)
                        .font(theme::semibold(13.5))
                        .color(colors::TEXT),
                )
                .wrap(),
            );
            if !toast.detail.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(&toast.detail)
                            .size(12.5)
                            .color(colors::TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            }
            if let Some(file) = &toast.file {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Open").clicked() {
                        open_in_explorer("", file);
                        done = true;
                    }
                    if ui.button("Show in folder").clicked() {
                        open_in_explorer("/select,", file);
                        done = true;
                    }
                });
            }
        });

        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, 4.0, colors::HOVER);
            }
            icons::paint(
                ui.painter(),
                rect.center(),
                icons::CLOSE,
                10.0,
                colors::TEXT_SECONDARY,
            );
            done |= response.clicked();
        });
    });
    done
}

/// Hands a saved file to Explorer. The path is quoted by hand because Explorer
/// does not follow the usual argument rules; Windows paths cannot contain `"`.
fn open_in_explorer(switch: &str, file: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("{}\"{}\"", switch, file.display()))
            .spawn();
    }

    #[cfg(not(windows))]
    let _ = (switch, file);
}
