//! Glyphs from Segoe MDL2 Assets, the icon font built into Windows.

use crate::theme::icon_font;
use eframe::egui::{Align2, Color32, Painter, Pos2};

pub const ADD: char = '\u{E710}';
pub const CLOSE: char = '\u{E711}';
pub const MORE: char = '\u{E712}';
pub const REMOVE: char = '\u{E738}';
pub const CHECK: char = '\u{E73E}';
pub const DELETE: char = '\u{E74D}';
pub const REDO: char = '\u{E7A6}';
pub const UNDO: char = '\u{E7A7}';
pub const ROTATE: char = '\u{E7AD}';
pub const DUPLICATE: char = '\u{E8C8}';
pub const OPEN: char = '\u{E8E5}';
pub const PAGES: char = '\u{E90C}';
pub const COMPLETED: char = '\u{E930}';
pub const FIT: char = '\u{E9A6}';
pub const FAILED: char = '\u{EA39}';
pub const COMPRESS: char = '\u{F012}';

pub fn paint(painter: &Painter, center: Pos2, glyph: char, size: f32, color: Color32) {
    painter.text(center, Align2::CENTER_CENTER, glyph, icon_font(size), color);
}
