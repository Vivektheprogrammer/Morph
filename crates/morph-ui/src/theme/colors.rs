//! Neutral Windows 11 dark palette: greys carry the layout, the accent is kept
//! for the primary action and the current selection.

use eframe::egui::Color32;

const fn grey(v: u8) -> Color32 {
    Color32::from_rgb(v, v, v)
}

// Surfaces, darkest first
pub const CANVAS: Color32 = grey(23);
pub const CHROME: Color32 = grey(32); // tab strip, sidebars, status bar
pub const LAYER: Color32 = grey(43); // command bar, active tab, flyouts
pub const CONTROL: Color32 = grey(55);
pub const HOVER: Color32 = grey(61);
pub const PRESSED: Color32 = grey(50);

pub const DIVIDER: Color32 = grey(52);
pub const BORDER: Color32 = grey(68);

pub const TEXT: Color32 = grey(255);
pub const TEXT_SECONDARY: Color32 = grey(197);
pub const TEXT_TERTIARY: Color32 = grey(150);
pub const TEXT_DISABLED: Color32 = grey(108);

pub const ACCENT: Color32 = Color32::from_rgb(76, 194, 255);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(70, 176, 232);
pub const ON_ACCENT: Color32 = Color32::BLACK;

pub const SUCCESS: Color32 = Color32::from_rgb(108, 203, 95);
pub const ERROR: Color32 = Color32::from_rgb(255, 153, 164);

pub const PAPER: Color32 = Color32::WHITE;
