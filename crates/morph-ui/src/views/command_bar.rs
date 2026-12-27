//! The single row of commands under the tabs.

use crate::components::button;
use crate::icons;
use crate::state::InsertPosition;
use crate::theme::colors;
use eframe::egui::{self, Align, Frame, Layout, Margin, Sense, Stroke, Ui, Vec2};

#[derive(Default)]
pub struct CommandBarAction {
    pub toggle_sidebar: bool,
    pub open: bool,
    pub insert_pages: bool,
    pub insert_pos_changed: Option<InsertPosition>,
    pub undo: bool,
    pub redo: bool,
    pub rotate_left: bool,
    pub rotate_right: bool,
    pub flip_180: bool,
    pub rotate_all: bool,
    pub duplicate_page: bool,
    pub delete_page: bool,
    pub toggle_compression: bool,
    pub save: bool,
}

pub struct CommandBarState<'a> {
    pub has_page: bool,
    pub page_count: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub sidebar_open: bool,
    pub compression_open: bool,
    pub insert_position: InsertPosition,
    pub save_label: &'a str,
}

pub fn render_command_bar(ui: &mut Ui, state: CommandBarState) -> CommandBarAction {
    let mut action = CommandBarAction::default();
    let has_document = state.page_count > 0;
    let has_page = state.has_page && has_document;

    let response = Frame::none()
        .fill(colors::LAYER)
        .inner_margin(Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.set_height(32.0);
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);

                action.toggle_sidebar = button::command(
                    ui,
                    icons::PAGES,
                    None,
                    "Pages sidebar (Ctrl+B)",
                    has_document,
                    has_document && state.sidebar_open,
                )
                .clicked();
                divider(ui);

                action.open =
                    button::command(ui, icons::OPEN, Some("Open"), "Open (Ctrl+O)", true, false)
                        .clicked();
                action.insert_pages = button::command(
                    ui,
                    icons::ADD,
                    Some("Add pages"),
                    "Add pages or pictures to this document",
                    has_document,
                    false,
                )
                .clicked();
                divider(ui);

                action.undo = button::command(
                    ui,
                    icons::UNDO,
                    None,
                    "Undo (Ctrl+Z)",
                    state.can_undo,
                    false,
                )
                .clicked();
                action.redo = button::command(
                    ui,
                    icons::REDO,
                    None,
                    "Redo (Ctrl+Y)",
                    state.can_redo,
                    false,
                )
                .clicked();
                divider(ui);

                action.rotate_right = button::command(
                    ui,
                    icons::ROTATE,
                    None,
                    "Rotate right (R). Shift+R rotates left",
                    has_page,
                    false,
                )
                .clicked();
                action.duplicate_page = button::command(
                    ui,
                    icons::DUPLICATE,
                    None,
                    "Duplicate page (Ctrl+D)",
                    has_page,
                    false,
                )
                .clicked();
                action.delete_page = button::command(
                    ui,
                    icons::DELETE,
                    None,
                    "Delete page (Del)",
                    has_page,
                    false,
                )
                .clicked();
                more_menu(ui, &state, &mut action);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 0.0);
                    action.save = button::accent(ui, state.save_label, has_document, 96.0)
                        .on_hover_text("Save a copy (Ctrl+S)")
                        .clicked();
                    action.toggle_compression = button::command(
                        ui,
                        icons::COMPRESS,
                        Some("Compress"),
                        "Make the saved file smaller",
                        has_document,
                        has_document && state.compression_open,
                    )
                    .clicked();
                });
            });
        })
        .response;

    ui.painter().hline(
        response.rect.x_range(),
        response.rect.bottom(),
        Stroke::new(1.0_f32, colors::DIVIDER),
    );

    action
}

fn more_menu(ui: &mut Ui, state: &CommandBarState, action: &mut CommandBarAction) {
    let id = ui.make_persistent_id("more_menu");
    let open = ui.memory(|m| m.is_popup_open(id));
    let button = button::command(ui, icons::MORE, None, "More", state.page_count > 0, open);
    if button.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }

    egui::popup_below_widget(
        ui,
        id,
        &button,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(230.0);
            ui.spacing_mut().item_spacing = Vec2::new(0.0, 1.0);
            action.rotate_left = menu_item(ui, "Rotate left", false);
            action.flip_180 = menu_item(ui, "Rotate 180°", false);
            action.rotate_all = menu_item(ui, "Rotate all pages", false);
            ui.separator();
            ui.add_space(2.0);
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
            ui.painter().text(
                egui::pos2(rect.left() + 30.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "Add pages",
                egui::FontId::proportional(12.0),
                colors::TEXT_TERTIARY,
            );
            for (position, label) in [
                (InsertPosition::End, "At the end"),
                (InsertPosition::AfterSelected, "After the current page"),
                (InsertPosition::Start, "At the start"),
            ] {
                if menu_item(ui, label, state.insert_position == position) {
                    action.insert_pos_changed = Some(position);
                }
            }
        },
    );
}

/// A full-width menu row with room for a check mark.
fn menu_item(ui: &mut Ui, label: &str, checked: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, colors::HOVER);
    }
    if checked {
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 14.0, rect.center().y),
            icons::CHECK,
            12.0,
            colors::TEXT,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 30.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        colors::TEXT,
    );
    response.clicked()
}

fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(13.0, 20.0), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1.0_f32, colors::BORDER),
    );
}
