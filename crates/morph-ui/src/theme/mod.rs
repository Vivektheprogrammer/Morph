pub mod colors;

use eframe::egui::{
    self, epaint::Shadow, Color32, FontData, FontDefinitions, FontFamily, FontId, Rounding, Stroke,
    TextStyle, Vec2,
};

const ICONS: &str = "icons";
const SEMIBOLD: &str = "semibold";

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Uses the fonts Windows ships with, so text and icons match the rest of the
/// desktop. A missing file falls back to egui's built-in font.
pub fn install_fonts(ctx: &egui::Context) {
    let folder = std::path::PathBuf::from(
        std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()),
    )
    .join("Fonts");

    let mut fonts = FontDefinitions::default();
    let mut load = |name: &str, file: &str| match std::fs::read(folder.join(file)) {
        Ok(data) => {
            fonts
                .font_data
                .insert(name.to_string(), FontData::from_owned(data));
            true
        }
        Err(_) => false,
    };
    let regular = load("segoe", "segoeui.ttf");
    let bold = load(SEMIBOLD, "seguisb.ttf");
    let icons = load(ICONS, "segmdl2.ttf");

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    if regular {
        proportional.insert(0, "segoe".to_string());
    }
    let fallback = proportional.clone();

    let mut family = |name: &str, present: bool| {
        let mut list = fallback.clone();
        if present {
            list.insert(0, name.to_string());
        }
        fonts.families.insert(FontFamily::Name(name.into()), list);
    };
    family(SEMIBOLD, bold);
    family(ICONS, icons);

    ctx.set_fonts(fonts);
}

/// Shadow under menus, tooltips and notifications.
pub fn flyout_shadow() -> Shadow {
    Shadow {
        offset: Vec2::new(0.0, 8.0),
        blur: 24.0,
        spread: 0.0,
        color: Color32::from_black_alpha(100),
    }
}

/// Shadow under a page on the canvas.
pub fn page_shadow() -> Shadow {
    Shadow {
        offset: Vec2::new(0.0, 2.0),
        blur: 12.0,
        spread: 0.0,
        color: Color32::from_black_alpha(110),
    }
}

pub fn apply_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(12.0)),
        (TextStyle::Body, FontId::proportional(13.5)),
        (TextStyle::Button, FontId::proportional(13.5)),
        (TextStyle::Monospace, FontId::monospace(12.5)),
        (TextStyle::Heading, semibold(18.0)),
    ]
    .into();
    style.spacing.button_padding = Vec2::new(12.0, 5.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.menu_margin = egui::Margin::same(5.0);
    style.interaction.selectable_labels = false;

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = colors::CHROME;
    visuals.window_fill = colors::LAYER;
    visuals.extreme_bg_color = colors::CANVAS;
    visuals.window_stroke = Stroke::new(1.0_f32, colors::BORDER);
    visuals.window_rounding = Rounding::same(8.0);
    visuals.menu_rounding = Rounding::same(8.0);
    visuals.window_shadow = flyout_shadow();
    visuals.popup_shadow = flyout_shadow();
    visuals.selection.bg_fill = colors::ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, colors::ON_ACCENT);
    visuals.slider_trailing_fill = true;
    visuals.override_text_color = None;

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, colors::DIVIDER);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, colors::TEXT_SECONDARY);

    // `bg_fill` draws checkboxes and slider rails; `weak_bg_fill` draws buttons.
    for (state, fill, border) in [
        (&mut widgets.inactive, colors::CONTROL, colors::BORDER),
        (&mut widgets.hovered, colors::HOVER, colors::BORDER),
        (&mut widgets.active, colors::PRESSED, colors::BORDER),
        (&mut widgets.open, colors::PRESSED, colors::BORDER),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0_f32, border);
        state.fg_stroke = Stroke::new(1.0_f32, colors::TEXT);
        state.rounding = Rounding::same(4.0);
        state.expansion = 0.0;
    }
    style.visuals = visuals;
    ctx.set_style(style);
}
