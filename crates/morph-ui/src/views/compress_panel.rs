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

    sender: mpsc::Sender<JobResult>,
    receiver: mpsc::Receiver<JobResult>,
    pending_key: String,
    pending_since: f64,
    estimate_key: String,
    estimate: Option<Result<Sizes, String>>,
    estimating: bool,
    exporting: bool,
    badge: Option<String>,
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
            sender,
            receiver,
            pending_key: String::new(),
            pending_since: 0.0,
            estimate_key: String::new(),
            estimate: None,
            estimating: false,
            exporting: false,
            badge: None,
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
        let folder = written.parent().unwrap_or_else(|| Path::new("."));
        let staging = OutputManager::create_staging_file(folder).map_err(|e| e.to_string())?;
        staging
            .as_file()
            .write_all(&result.data)
            .map_err(|e| e.to_string())?;
        OutputManager::finalize_atomic(staging, &written).map_err(|e| e.to_string())?;
        after = result.data.len() as u64;
    }
    Ok((written, Sizes { before, after }))
}

fn describe(sizes: &Sizes) -> String {
    let percent = if sizes.before > 0 {
        sizes.before.saturating_sub(sizes.after) as f64 * 100.0 / sizes.before as f64
    } else {
        0.0
    };
    format!(
        "{} → {} ({:.0}% smaller)",
        format_size(sizes.before),
        format_size(sizes.after),
        percent
    )
}

impl CompressPanel {
    /// Whether "Export PDF" should compress its output.
    pub fn enabled(&self) -> bool {
        self.choice != Choice::Off
    }

    pub fn exporting(&self) -> bool {
        self.exporting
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
        self.badge = None;
    }

    pub fn start_export(&mut self, pages: Vec<PageSpec>, target: PathBuf, ctx: &egui::Context) {
        let options = self.options();
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        self.exporting = true;
        self.badge = None;
        std::thread::spawn(move || {
            let result = assemble_and_compress(&pages, &target, &options);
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
                        self.badge = Some(describe(&sizes));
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
        let key = format!("{:?}|{}", self.options(), page_keys.join("|"));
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
                let target = folder.join("estimate.pdf");
                let sizes = assemble_and_compress(&pages, &target, &options).map(|(_, s)| s);
                let _ = std::fs::remove_dir_all(&folder);
                sizes
            });
            let _ = sender.send(JobResult::Estimate(key, result));
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.add_space(10.0);
        ui.label(
            RichText::new("Compression & Size Optimization")
                .strong()
                .color(colors::TEXT_PRIMARY),
        );
        ui.add_space(8.0);

        for (choice, label) in [
            (Choice::Off, "No compression"),
            (Choice::Original, "Original (Lossless)"),
            (Choice::Balanced, "Balanced (Email ~150 DPI)"),
            (Choice::Maximum, "Maximum (Smallest File)"),
        ] {
            if ui.radio(self.choice == choice, label).clicked() {
                self.select(choice);
            }
        }

        if !self.enabled() {
            return;
        }

        ui.separator();
        let lossy = matches!(self.choice, Choice::Balanced | Choice::Maximum);
        ui.add_enabled_ui(lossy, |ui| {
            ui.label("Image quality");
            ui.add(egui::Slider::new(&mut self.quality, 1..=100).suffix("%"));
            ui.label("Maximum resolution");
            ui.horizontal(|ui| {
                for dpi in [72, 150, 300] {
                    ui.selectable_value(&mut self.dpi, dpi, format!("{} DPI", dpi));
                }
            });
        });
        ui.checkbox(&mut self.grayscale, "Grayscale images");
        ui.checkbox(&mut self.strip_metadata, "Remove metadata");

        ui.separator();
        if self.exporting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Exporting…");
            });
        } else if self.estimating {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Estimating size…");
            });
        } else {
            match &self.estimate {
                Some(Ok(sizes)) => {
                    ui.label("Estimated size");
                    ui.label(RichText::new(describe(sizes)).strong());
                }
                Some(Err(e)) => {
                    ui.colored_label(colors::DESTRUCTIVE, e);
                }
                None => {}
            }
        }

        if let Some(badge) = &self.badge {
            ui.add_space(8.0);
            egui::Frame::none()
                .fill(colors::BADGE_IMG_BG)
                .inner_margin(egui::Margin::same(8.0))
                .rounding(6.0)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Saved: {}", badge)).color(colors::BADGE_IMG_TXT),
                    );
                });
        }
    }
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
