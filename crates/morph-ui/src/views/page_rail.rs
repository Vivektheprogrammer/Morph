use crate::state::PageItem;
use crate::theme::colors;
use eframe::egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::collections::HashMap;
use std::path::PathBuf;

pub struct PageRailAction {
    pub selected: Option<usize>,
    pub rotate_cw: Option<usize>,
    pub rotate_ccw: Option<usize>,
    pub flip_180: Option<usize>,
    pub duplicate: Option<usize>,
    pub move_up: Option<usize>,
    pub move_down: Option<usize>,
    pub reorder: Option<(usize, usize)>,
    pub delete: Option<usize>,
    pub request_textures: Vec<(usize, PathBuf)>,
}

pub fn render_page_rail(
    ui: &mut Ui,
    pages: &[PageItem],
    selected_idx: Option<usize>,
    thumb_textures: &HashMap<usize, eframe::egui::TextureHandle>,
    preview_textures: &HashMap<usize, eframe::egui::TextureHandle>,
) -> PageRailAction {
    let mut action = PageRailAction {
        selected: None,
        rotate_cw: None,
        rotate_ccw: None,
        flip_180: None,
        duplicate: None,
        move_up: None,
        move_down: None,
        reorder: None,
        delete: None,
        request_textures: Vec::new(),
    };

    // Track dragging across cards using egui memory
    let drag_id = ui.make_persistent_id("page_rail_dragged_idx");
    let mut current_drag: Option<usize> = ui.memory(|m| m.data.get_temp(drag_id));

    // Virtualized ScrollArea of fixed-height rows
    let card_height = 140.0_f32;
    let available_h = ui.available_height().max(100.0);

    eframe::egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        .max_height(available_h)
        .show_rows(ui, card_height, pages.len(), |ui, row_range| {
            ui.spacing_mut().item_spacing.y = 4.0;

            for idx in row_range {
                let page = &pages[idx];
                let is_selected = selected_idx == Some(idx);

                let (card_rect, card_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), card_height),
                    Sense::click_and_drag(),
                );

                if is_selected || card_resp.hovered() {
                    let fill = if is_selected {
                        colors::LAYER
                    } else {
                        colors::PRESSED
                    };
                    ui.painter()
                        .rect_filled(card_rect.shrink2(Vec2::new(6.0, 0.0)), 6.0, fill);
                }

                // Thumbnail sheet inside card
                let max_thumb_size = Vec2::new(100.0, 102.0);
                let slot_center = Pos2::new(card_rect.center().x, card_rect.min.y + 62.0);

                if !thumb_textures.contains_key(&page.id)
                    && !preview_textures.contains_key(&page.id)
                {
                    if let Some(path) = page.thumbnail_path.as_ref().or(page.highres_path.as_ref())
                    {
                        action.request_textures.push((page.id, path.to_path_buf()));
                    }
                }

                let tex_opt = thumb_textures
                    .get(&page.id)
                    .or_else(|| preview_textures.get(&page.id));

                let raw_aspect = if let Some(tex) = tex_opt {
                    let s = tex.size_vec2();
                    if s.y > 0.0 {
                        s.x / s.y
                    } else {
                        0.707
                    }
                } else {
                    0.707
                };

                let deg_int = ((page.rotation_degrees % 360) + 360) % 360;
                let is_rotated_sideways = deg_int == 90 || deg_int == 270;
                let aspect = if is_rotated_sideways {
                    1.0 / raw_aspect
                } else {
                    raw_aspect
                };

                let (thumb_w, thumb_h) = if aspect > (max_thumb_size.x / max_thumb_size.y) {
                    (max_thumb_size.x, max_thumb_size.x / aspect)
                } else {
                    (max_thumb_size.y * aspect, max_thumb_size.y)
                };

                let sheet_rect = Rect::from_center_size(slot_center, Vec2::new(thumb_w, thumb_h));

                // 2. White sheet background
                ui.painter().rect_filled(sheet_rect, 1.0, colors::PAPER);

                // 3. Render thumbnail image onto sheet with GPU rotation (0 flicker)
                if let Some(tex) = tex_opt {
                    if page.rotation_degrees != 0 {
                        let rad = (page.rotation_degrees as f32).to_radians();
                        let unrotated_size = if is_rotated_sideways {
                            Vec2::new(thumb_h, thumb_w)
                        } else {
                            Vec2::new(thumb_w, thumb_h)
                        };
                        let img = eframe::egui::Image::new(tex)
                            .fit_to_exact_size(unrotated_size)
                            .rounding(1.0)
                            .rotate(rad, Vec2::splat(0.5));
                        let unrotated_rect =
                            Rect::from_center_size(sheet_rect.center(), unrotated_size);
                        ui.allocate_new_ui(
                            eframe::egui::UiBuilder::new().max_rect(unrotated_rect),
                            |ui| {
                                ui.add(img);
                            },
                        );
                    } else {
                        ui.painter().image(
                            tex.id(),
                            sheet_rect,
                            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                } else {
                    // Minimal placeholder
                    ui.painter().text(
                        sheet_rect.center(),
                        Align2::CENTER_CENTER,
                        format!("{}", idx + 1),
                        FontId::proportional(13.0),
                        Color32::from_rgb(148, 163, 184),
                    );
                }

                // Outline on the current page
                if is_selected {
                    ui.painter().rect_stroke(
                        sheet_rect.expand(3.0),
                        3.0,
                        Stroke::new(2.0_f32, colors::ACCENT),
                    );
                }

                // Page number below the thumbnail
                ui.painter().text(
                    Pos2::new(card_rect.center().x, card_rect.max.y - 13.0),
                    Align2::CENTER_CENTER,
                    idx + 1,
                    FontId::proportional(12.0),
                    if is_selected {
                        colors::TEXT
                    } else {
                        colors::TEXT_TERTIARY
                    },
                );

                // Click to select
                if card_resp.clicked() {
                    action.selected = Some(idx);
                }

                // Drag-and-drop reordering handling
                if card_resp.drag_started() {
                    current_drag = Some(idx);
                }

                if let Some(dragged_from) = current_drag {
                    if dragged_from != idx
                        && card_rect
                            .contains(ui.input(|i| i.pointer.hover_pos().unwrap_or(Pos2::ZERO)))
                    {
                        // Draw drag drop insertion indicator line
                        let indicator_y = if dragged_from < idx {
                            card_rect.max.y
                        } else {
                            card_rect.min.y
                        };
                        ui.painter().line_segment(
                            [
                                Pos2::new(card_rect.min.x, indicator_y),
                                Pos2::new(card_rect.max.x, indicator_y),
                            ],
                            Stroke::new(2.0_f32, colors::ACCENT),
                        );
                        if ui.input(|i| i.pointer.any_released()) {
                            action.reorder = Some((dragged_from, idx));
                            current_drag = None;
                        }
                    }
                }

                // Context Menu on Right Click (Acrobat style)
                card_resp.context_menu(|ui| {
                    ui.set_min_width(200.0);

                    if ui.button("Rotate Clockwise 90°").clicked() {
                        action.rotate_cw = Some(idx);
                        ui.close_menu();
                    }
                    if ui.button("Rotate Counter-Clockwise 90°").clicked() {
                        action.rotate_ccw = Some(idx);
                        ui.close_menu();
                    }
                    if ui.button("Flip 180°").clicked() {
                        action.flip_180 = Some(idx);
                        ui.close_menu();
                    }

                    ui.separator();

                    if ui.button("Duplicate Page").clicked() {
                        action.duplicate = Some(idx);
                        ui.close_menu();
                    }

                    if idx > 0 {
                        if ui.button("Move Up").clicked() {
                            action.move_up = Some(idx);
                            ui.close_menu();
                        }
                    }

                    if idx + 1 < pages.len() {
                        if ui.button("Move Down").clicked() {
                            action.move_down = Some(idx);
                            ui.close_menu();
                        }
                    }

                    ui.separator();

                    let del_btn = eframe::egui::Button::new(
                        RichText::new("Delete Page").color(colors::ERROR),
                    );
                    if ui.add(del_btn).clicked() {
                        action.delete = Some(idx);
                        ui.close_menu();
                    }
                });
            }
        });

    if ui.input(|i| i.pointer.any_released()) {
        current_drag = None;
    }
    ui.memory_mut(|m| m.data.insert_temp(drag_id, current_drag));

    action
}
