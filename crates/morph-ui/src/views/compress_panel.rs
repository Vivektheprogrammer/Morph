//! "Compression & Size Optimization" panel: settings, live size estimate and
//! background export.

use crate::state::get_cache_dir;
use crate::theme::colors;
use eframe::egui::{self, RichText, Ui};
use morph_core::engines::pdf::{PageSpec, PdfEngine};
use morph_core::output::{OutputManager, OutputOptions};
use morph_core::{format_size, CompressEngine, CompressOptions, Preset};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// Settings must be unchanged this long before an estimate starts.
const DEBOUNCE_SECONDS: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Off,
    Original,
    Balanced,
    Maximum,
}

pub struct Sizes {
    before: u64,
    after: u64,
}

pub enum JobResult {
    Estimate(String, Result<Sizes, String>),
    Export(Result<(PathBuf, Sizes), String>),
}

pub struct CompressPanel {
    pub open: bool,
    choice: Choice,
    quality: u8,
    dpi: u32,
    grayscale: bool,
    strip_metadata: bool,
    /// Turn a single picture into a PDF instead of keeping its format.
    as_pdf: bool,

    sender: mpsc::Sender<JobResult>,
    receiver: mpsc::Receiver<JobResult>,
    pending_key: String,
    pending_since: f64,
    estimate_key: String,
    estimate: Option<Result<Sizes, String>>,
    estimating: bool,
    exporting: bool,
    exported: Option<Sizes>,
}

impl Default for CompressPanel {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            open: false,
            choice: Choice::Off,
            quality: 75,
            dpi: 150,
            grayscale: false,
            strip_metadata: false,
            as_pdf: false,
            sender,
            receiver,
            pending_key: String::new(),
            pending_since: 0.0,
            estimate_key: String::new(),
            estimate: None,
            estimating: false,
            exporting: false,
            exported: None,
        }
    }
}

/// Writes the assembled pages to `target`, then compresses that file.
fn assemble_and_compress(
    pages: &[PageSpec],
    target: &Path,
    options: &CompressOptions,
) -> Result<(PathBuf, Sizes), String> {
    let output = OutputOptions {
        overwrite: true,
        custom_output_dir: target.parent().map(Path::to_path_buf),
        custom_filename: target
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string),
    };
    let written = PdfEngine::assemble_document(pages, &output).map_err(|e| e.to_string())?;
    let data = std::fs::read(&written).map_err(|e| e.to_string())?;
    let result = CompressEngine::compress_bytes(&data, options).map_err(|e| e.to_string())?;

    let before = data.len() as u64;
    let mut after = before;
    // A change the user asked for is applied even when it saves nothing.
    if result.data.len() < data.len() || options.grayscale || options.strip_metadata {
        write_atomically(&written, &result.data)?;
        after = result.data.len() as u64;
    }
    Ok((written, Sizes { before, after }))
}

/// The format a document is saved back to when it is a single picture, as the
/// extension of the source file. `None` means it can only become a PDF.
pub fn picture_format(pages: &[PageSpec]) -> Option<String> {
    let [page] = pages else {
        return None;
    };
    let extension = page.source_path.extension()?.to_str()?.to_ascii_lowercase();
    (page.is_image && matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp"))
        .then_some(extension)
}

/// The picture with its rotation applied, in its original format. An unrotated
/// picture is returned byte for byte.
fn picture_bytes(page: &PageSpec) -> Result<Vec<u8>, String> {
    let data = std::fs::read(&page.source_path).map_err(|e| e.to_string())?;
    let turns = page.rotation.rem_euclid(360);
    if turns == 0 {
        return Ok(data);
    }

    let reader = ::image::ImageReader::new(std::io::Cursor::new(&data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let format = reader.format().ok_or("Unknown picture format")?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation =
        ::image::ImageDecoder::orientation(&mut decoder).map_err(|e| e.to_string())?;
    let mut picture = ::image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    picture.apply_orientation(orientation);
    let picture = match turns {
        90 => picture.rotate90(),
        180 => picture.rotate180(),
        _ => picture.rotate270(),
    };

    let mut out = Vec::new();
    if format == ::image::ImageFormat::Jpeg {
        let encoder = ::image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
        picture.write_with_encoder(encoder)
    } else {
        picture.write_to(&mut std::io::Cursor::new(&mut out), format)
    }
    .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Saves a picture to `target`, compressing it first if `options` is given.
fn save_picture(
    page: &PageSpec,
    target: &Path,
    options: Option<&CompressOptions>,
) -> Result<(PathBuf, Sizes), String> {
    let before = std::fs::metadata(&page.source_path)
        .map_err(|e| e.to_string())?
        .len();
    let mut data = picture_bytes(page)?;
    if let Some(options) = options {
        let result = CompressEngine::compress_bytes(&data, options).map_err(|e| e.to_string())?;
        if result.data.len() < data.len() || options.grayscale || options.strip_metadata {
            data = result.data;
        }
    }
    write_atomically(target, &data)?;
    let after = data.len() as u64;
    Ok((target.to_path_buf(), Sizes { before, after }))
}

fn write_atomically(target: &Path, data: &[u8]) -> Result<(), String> {
    let folder = target.parent().unwrap_or_else(|| Path::new("."));
    let staging = OutputManager::create_staging_file(folder).map_err(|e| e.to_string())?;
    staging
        .as_file()
        .write_all(data)
        .map_err(|e| e.to_string())?;
    OutputManager::finalize_atomic(staging, target).map_err(|e| e.to_string())?;
    Ok(())
}

impl Sizes {
    fn percent(&self) -> f64 {
        if self.before == 0 {
            return 0.0;
        }
        self.before.saturating_sub(self.after) as f64 * 100.0 / self.before as f64
    }
}

impl CompressPanel {
    /// Whether "Export PDF" should compress its output.
    pub fn enabled(&self) -> bool {
        self.choice != Choice::Off
    }

    pub fn exporting(&self) -> bool {
        self.exporting
    }

    /// The picture format Export will write, or `None` for a PDF.
    pub fn save_format(&self, pages: &[PageSpec]) -> Option<String> {
        picture_format(pages).filter(|_| !self.as_pdf)
    }

    fn options(&self) -> CompressOptions {
        let lossy = matches!(self.choice, Choice::Balanced | Choice::Maximum);
        CompressOptions {
            quality: lossy.then_some(self.quality),
            dpi: lossy.then_some(self.dpi),
            grayscale: self.grayscale,
            strip_metadata: self.strip_metadata,
            ..Default::default()
        }
    }

    fn select(&mut self, choice: Choice) {
        let preset = match choice {
            Choice::Balanced => Preset::Email,
            Choice::Maximum => Preset::Max,
            _ => Preset::Lossless,
        };
        let defaults = CompressOptions::from_preset(preset);
        self.quality = defaults.quality.unwrap_or(self.quality);
        self.dpi = defaults.dpi.unwrap_or(self.dpi);
        self.strip_metadata = defaults.strip_metadata;
        self.choice = choice;
        self.exported = None;
    }

    pub fn start_export(&mut self, pages: Vec<PageSpec>, target: PathBuf, ctx: &egui::Context) {
        let picture = self.save_format(&pages).is_some();
        let enabled = self.enabled();
        let options = self.options();
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        self.exporting = true;
        self.exported = None;
        std::thread::spawn(move || {
            let result = if picture {
                save_picture(&pages[0], &target, enabled.then_some(&options))
            } else {
                assemble_and_compress(&pages, &target, &options)
            };
            let _ = sender.send(JobResult::Export(result));
            ctx.request_repaint();
        });
    }

    /// Collects finished jobs. Returns the outcome of an export, if one ended.
    pub fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        let mut exported = None;
        while let Ok(result) = self.receiver.try_recv() {
            match result {
                JobResult::Estimate(key, sizes) => {
                    self.estimating = false;
                    self.estimate_key = key;
                    self.estimate = Some(sizes);
                }
                JobResult::Export(outcome) => {
                    self.exporting = false;
                    exported = Some(outcome.map(|(path, sizes)| {
                        self.exported = Some(sizes);
                        path
                    }));
                }
            }
        }
        exported
    }

    /// Starts a background estimate once pages and settings have settled.
    pub fn update_estimate(&mut self, pages: &[PageSpec], ctx: &egui::Context) {
        if !self.open || !self.enabled() || pages.is_empty() {
            return;
        }
        let page_keys: Vec<String> = pages
            .iter()
            .map(|p| {
                format!(
                    "{}:{}:{}",
                    p.source_path.display(),
                    p.page_number,
                    p.rotation
                )
            })
            .collect();
        let picture = self.save_format(pages).is_some();
        let key = format!("{:?}|{}|{}", self.options(), picture, page_keys.join("|"));
        // Changed settings make the last export's figures stale.
        if key != self.estimate_key && !self.estimate_key.is_empty() {
            self.exported = None;
        }
        if key == self.estimate_key || self.estimating {
            return;
        }

        let now = ctx.input(|i| i.time);
        if key != self.pending_key {
            self.pending_key = key.clone();
            self.pending_since = now;
        }
        if now - self.pending_since < DEBOUNCE_SECONDS {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }

        let options = self.options();
        let pages = pages.to_vec();
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        self.estimating = true;
        std::thread::spawn(move || {
            let result = tempfile_dir().and_then(|folder| {
                let target = folder.join("estimate.out");
                let sizes = if picture {
                    save_picture(&pages[0], &target, Some(&options))
                } else {
                    assemble_and_compress(&pages, &target, &options)
                }
                .map(|(_, s)| s);
                let _ = std::fs::remove_dir_all(&folder);
                sizes
            });
            let _ = sender.send(JobResult::Estimate(key, result));
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut Ui, pages: &[PageSpec]) {
        style_controls(ui);
        let format = picture_format(pages);
        let picture = self.save_format(pages);
        let kind = picture
            .as_ref()
            .map_or("PDF".to_string(), |f| f.to_ascii_uppercase());
        ui.label(
            RichText::new("Compress")
                .size(15.0)
                .strong()
                .color(colors::TEXT_PRIMARY),
        );
        ui.label(
            RichText::new(match picture {
                Some(_) => format!("Applied when you click Save {}", kind),
                None => "Applied when you click Export PDF".to_string(),
            })
            .size(11.0)
            .color(colors::TEXT_SECONDARY),
        );
        ui.add_space(12.0);

        if let Some(format) = format {
            section(ui, "SAVE AS");
            ui.horizontal(|ui| {
                for (as_pdf, label) in [(false, format.to_ascii_uppercase()), (true, "PDF".into())]
                {
                    let mut button = egui::Button::new(label).min_size(egui::vec2(72.0, 28.0));
                    if self.as_pdf == as_pdf {
                        button = button.fill(colors::ACCENT);
                    }
                    if ui.add(button).clicked() {
                        self.as_pdf = as_pdf;
                        self.exported = None;
                    }
                }
            });
            ui.add_space(8.0);
        }

        let is_picture = picture.is_some();
        for (choice, title, detail) in [
            (Choice::Off, "No compression", "Export as it is"),
            (Choice::Original, "Lossless", "Same quality, tidier file"),
            (
                Choice::Balanced,
                "Balanced",
                if is_picture {
                    "Smaller file, good quality"
                } else {
                    "For email, about 150 DPI"
                },
            ),
            (
                Choice::Maximum,
                "Smallest",
                if is_picture {
                    "Lower quality, smallest file"
                } else {
                    "Lower quality, about 72 DPI"
                },
            ),
        ] {
            if preset_card(ui, self.choice == choice, title, detail) {
                self.select(choice);
            }
        }

        if self.enabled() {
            self.show_settings(ui, is_picture);
            ui.add_space(14.0);
            self.show_result(ui);
        }
    }

    fn show_settings(&mut self, ui: &mut Ui, is_picture: bool) {
        if matches!(self.choice, Choice::Balanced | Choice::Maximum) {
            section(ui, "IMAGE QUALITY");
            ui.spacing_mut().slider_width = ui.available_width() - 56.0;
            ui.add(egui::Slider::new(&mut self.quality, 1..=100).suffix("%"));
        }

        // Resolution limits apply to pictures placed inside a PDF.
        if !is_picture && matches!(self.choice, Choice::Balanced | Choice::Maximum) {
            section(ui, "MAXIMUM RESOLUTION");
            ui.columns(3, |columns| {
                for (column, dpi) in columns.iter_mut().zip([72, 150, 300]) {
                    let size = egui::vec2(column.available_width(), 28.0);
                    let selected = self.dpi == dpi;
                    let mut button = egui::Button::new(format!("{} DPI", dpi)).min_size(size);
                    if selected {
                        button = button.fill(colors::ACCENT);
                    }
                    if column.add(button).clicked() {
                        self.dpi = dpi;
                    }
                }
            });
        }

        section(ui, "OPTIONS");
        ui.checkbox(&mut self.grayscale, "Grayscale");
        ui.checkbox(&mut self.strip_metadata, "Remove metadata");
    }

    fn show_result(&mut self, ui: &mut Ui) {
        egui::Frame::none()
            .fill(colors::SURFACE_ELEVATED)
            .stroke(egui::Stroke::new(1.0_f32, colors::BORDER_SUBTLE))
            .inner_margin(egui::Margin::same(12.0))
            .rounding(8.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.exporting || self.estimating {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if self.exporting {
                            "Exporting..."
                        } else {
                            "Estimating size..."
                        });
                    });
                    return;
                }
                let (title, sizes) = match (&self.exported, &self.estimate) {
                    (Some(sizes), _) => ("Exported", sizes),
                    (None, Some(Ok(sizes))) => ("Estimated size", sizes),
                    (None, Some(Err(e))) => {
                        ui.colored_label(colors::DESTRUCTIVE, e);
                        return;
                    }
                    (None, None) => return,
                };
                ui.label(
                    RichText::new(title)
                        .size(11.0)
                        .color(colors::TEXT_SECONDARY),
                );
                ui.label(
                    RichText::new(format_size(sizes.after))
                        .size(22.0)
                        .strong()
                        .color(colors::TEXT_PRIMARY),
                );
                let percent = sizes.percent();
                let (text, color) = if percent >= 1.0 {
                    (
                        format!("{:.0}% smaller than {}", percent, format_size(sizes.before)),
                        colors::BADGE_IMG_TXT,
                    )
                } else {
                    (
                        "Already optimized at this setting".to_string(),
                        colors::BADGE_ROT_TXT,
                    )
                };
                ui.label(RichText::new(text).size(12.0).color(color));
            });
    }
}

/// The app theme hides inactive widget backgrounds, which makes checkboxes and
/// slider rails invisible, so this panel restores them.
fn style_controls(ui: &mut Ui) {
    let visuals = ui.visuals_mut();
    visuals.slider_trailing_fill = true;
    let inactive = &mut visuals.widgets.inactive;
    inactive.bg_fill = colors::SURFACE_ACTIVE;
    inactive.weak_bg_fill = colors::SURFACE_ELEVATED;
    inactive.bg_stroke = egui::Stroke::new(1.0_f32, colors::BORDER_CARD_HOVER);
    ui.spacing_mut().item_spacing.y = 6.0;
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(12.0);
    ui.label(
        RichText::new(title)
            .size(10.5)
            .strong()
            .color(colors::TEXT_SECONDARY),
    );
}

/// A full-width selectable row with a radio dot, title and description.
fn preset_card(ui: &mut Ui, selected: bool, title: &str, detail: &str) -> bool {
    let size = egui::vec2(ui.available_width(), 46.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let (fill, border) = if selected {
        (colors::SURFACE_CARD_SELECTED, colors::ACCENT)
    } else if response.hovered() {
        (colors::SURFACE_HOVER, colors::BORDER_CARD_HOVER)
    } else {
        (colors::SURFACE_ELEVATED, colors::BORDER_SUBTLE)
    };
    let painter = ui.painter();
    painter.rect(rect, 6.0, fill, egui::Stroke::new(1.0_f32, border));

    let dot = egui::pos2(rect.left() + 18.0, rect.center().y);
    let ring = if selected {
        colors::ACCENT
    } else {
        colors::TEXT_MUTED
    };
    painter.circle_stroke(dot, 7.0, egui::Stroke::new(1.5_f32, ring));
    if selected {
        painter.circle_filled(dot, 3.5, colors::ACCENT);
    }
    for (offset, text, font_size, color) in [
        (-8.0, title, 13.0, colors::TEXT_PRIMARY),
        (9.0, detail, 11.0, colors::TEXT_SECONDARY),
    ] {
        painter.text(
            egui::pos2(rect.left() + 34.0, rect.center().y + offset),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(font_size),
            color,
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// A private folder for one estimate, inside the session's cache directory.
fn tempfile_dir() -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let folder = get_cache_dir().join(format!("estimate_{}", nanos));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_saves_in_its_own_format_with_rotation() {
        let folder = tempfile_dir().unwrap();
        let source = folder.join("photo.jpg");
        ::image::RgbImage::from_fn(640, 480, |x, y| {
            ::image::Rgb([(x % 251) as u8, (y % 241) as u8, 90])
        })
        .save(&source)
        .unwrap();
        let original = std::fs::read(&source).unwrap();
        let mut pages = [PageSpec {
            source_path: source.clone(),
            page_number: 1,
            is_image: true,
            rotation: 0,
        }];
        assert_eq!(picture_format(&pages).as_deref(), Some("jpg"));

        let target = folder.join("copy.jpg");
        save_picture(&pages[0], &target, None).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), original);

        pages[0].rotation = 90;
        let mut panel = CompressPanel::default();
        panel.select(Choice::Maximum);
        let (_, sizes) = save_picture(&pages[0], &target, Some(&panel.options())).unwrap();
        let saved = ::image::open(&target).unwrap();
        assert_eq!((saved.width(), saved.height()), (480, 640));
        assert!(sizes.after < sizes.before);
        assert_eq!(std::fs::read(&source).unwrap(), original);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn export_overwrites_target_with_the_compressed_pdf() {
        let folder = tempfile_dir().unwrap();
        let image = folder.join("scan.png");
        ::image::RgbImage::from_fn(1600, 1200, |x, y| {
            ::image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x * y) % 239) as u8])
        })
        .save(&image)
        .unwrap();
        let pages = [PageSpec {
            source_path: image,
            page_number: 1,
            is_image: true,
            rotation: 0,
        }];
        let target = folder.join("out.pdf");
        std::fs::write(&target, "old").unwrap();

        let mut panel = CompressPanel::default();
        panel.select(Choice::Maximum);
        let (written, sizes) = assemble_and_compress(&pages, &target, &panel.options()).unwrap();

        assert_eq!(written, target);
        assert!(sizes.after < sizes.before);
        assert_eq!(std::fs::metadata(&target).unwrap().len(), sizes.after);
        assert_eq!(PdfEngine::page_count(&target).unwrap(), 1);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
