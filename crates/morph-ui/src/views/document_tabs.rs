use crate::icons;
use crate::state::DocumentState;
use crate::theme::colors;
use eframe::egui::{
    self, Color32, FontId, Frame, Margin, Pos2, Rect, Rounding, Sense, Stroke, Ui, Vec2,
};

const TAB_HEIGHT: f32 = 32.0;

#[derive(Default)]
pub struct DocumentTabsAction {
    pub open_new_document: bool,
    pub switch_to_document: Option<usize>,
    pub close_document: Option<usize>,
}

pub fn render_document_tabs(
    ui: &mut Ui,
    documents: &[DocumentState],
    active_doc_id: Option<usize>,
) -> DocumentTabsAction {
    let mut action = DocumentTabsAction::default();
    if documents.is_empty() {
        return action;
    }

    Frame::none()
        .fill(colors::CHROME)
        .inner_margin(Margin {
            left: 8.0,
            right: 8.0,
            top: 6.0,
            bottom: 0.0,
        })
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
                        for doc in documents {
                            tab(ui, doc, active_doc_id == Some(doc.id), &mut action);
                        }

                        ui.add_space(4.0);
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::splat(TAB_HEIGHT), Sense::click());
                        if response.hovered() {
                            ui.painter()
                                .rect_filled(rect.shrink(3.0), 4.0, colors::HOVER);
                        }
                        icons::paint(
                            ui.painter(),
                            rect.center(),
                            icons::ADD,
                            12.0,
                            colors::TEXT_SECONDARY,
                        );
                        action.open_new_document |=
                            response.on_hover_text("Open (Ctrl+O)").clicked();
                    });
                });
        });

    action
}

fn tab(ui: &mut Ui, doc: &DocumentState, active: bool, action: &mut DocumentTabsAction) {
    let font = FontId::proportional(13.0);
    let color = if active {
        colors::TEXT
    } else {
        colors::TEXT_SECONDARY
    };

    // Let egui elide names that do not fit.
    let mut job = egui::text::LayoutJob::simple_singleline(doc.file_name.clone(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(180.0);
    let galley = ui.fonts(|f| f.layout_job(job));

    let width = (galley.size().x + 52.0).max(140.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, TAB_HEIGHT), Sense::click());

    let fill = if active {
        colors::LAYER
    } else if response.hovered() {
        colors::PRESSED
    } else {
        Color32::TRANSPARENT
    };
    let rounding = Rounding {
        nw: 8.0,
        ne: 8.0,
        sw: 0.0,
        se: 0.0,
    };
    ui.painter().rect_filled(rect, rounding, fill);
    ui.painter().galley(
        Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );

    let close = Rect::from_center_size(
        Pos2::new(rect.right() - 18.0, rect.center().y),
        Vec2::splat(20.0),
    );
    let close_hovered = response.hovered()
        && ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|p| close.contains(p));
    if active || response.hovered() {
        if close_hovered {
            ui.painter().rect(close, 4.0, colors::HOVER, Stroke::NONE);
        }
        icons::paint(
            ui.painter(),
            close.center(),
            icons::CLOSE,
            9.0,
            colors::TEXT_SECONDARY,
        );
    }

    if response.middle_clicked() || (response.clicked() && close_hovered) {
        action.close_document = Some(doc.id);
    } else if response.clicked() {
        action.switch_to_document = Some(doc.id);
    }
    response.on_hover_text(doc.file_path.display().to_string());
}
