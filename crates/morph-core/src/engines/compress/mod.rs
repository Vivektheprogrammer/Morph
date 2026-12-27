//! File size optimization for PDF, JPEG, PNG and WebP.

mod image;
mod jpegtran;
mod pdf;

use crate::error::{MorphError, Result};
use crate::output::{OutputManager, OutputOptions};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Files above this size are rejected: they are processed entirely in memory.
const MAX_INPUT_BYTES: u64 = 1024 * 1024 * 1024;

/// Extensions accepted by the compression engine.
pub const COMPRESSIBLE_EXTENSIONS: &[&str] = &["pdf", "jpg", "jpeg", "png", "webp"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preset {
    /// Structural cleanup only; pixels are never changed.
    #[default]
    Lossless,
    /// About 150 DPI, quality 75.
    Email,
    /// About 96 DPI, quality 65.
    Web,
    /// About 72 DPI, quality 50, metadata removed.
    Max,
}

impl Preset {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "lossless" => Some(Self::Lossless),
            "email" => Some(Self::Email),
            "web" => Some(Self::Web),
            "max" => Some(Self::Max),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CompressOptions {
    /// Lossy JPEG/WebP quality (1-100). `None` means never re-encode lossily.
    pub quality: Option<u8>,
    /// Downsample images in PDFs that are displayed above this resolution.
    pub dpi: Option<u32>,
    pub grayscale: bool,
    /// 1-bit black and white, for scanned text (PDF and PNG).
    pub monochrome: bool,
    pub strip_metadata: bool,
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    /// Resize factor in the range (0, 1].
    pub scale: Option<f32>,
    /// Find the best settings that bring the file strictly under this size.
    pub target_size: Option<u64>,
}

impl CompressOptions {
    pub fn from_preset(preset: Preset) -> Self {
        let (quality, dpi) = match preset {
            Preset::Lossless => (None, None),
            Preset::Email => (Some(75), Some(150)),
            Preset::Web => (Some(65), Some(96)),
            Preset::Max => (Some(50), Some(72)),
        };
        Self {
            quality,
            dpi,
            strip_metadata: preset == Preset::Max,
            ..Default::default()
        }
    }

    /// True when the caller asked for a visible or privacy change, so the result
    /// must be written even if it is not smaller.
    fn requires_output(&self) -> bool {
        self.grayscale
            || self.monochrome
            || self.strip_metadata
            || self.scale.is_some_and(|s| s < 1.0)
            || self.max_width.is_some()
            || self.max_height.is_some()
    }

    /// Factor by which an image of `width` x `height` must shrink to honour
    /// `scale`, `max_width` and `max_height`. Never above 1.
    fn resize_factor(&self, width: u32, height: u32) -> f64 {
        let mut factor = f64::from(self.scale.unwrap_or(1.0)).clamp(0.01, 1.0);
        if let Some(max) = self.max_width {
            factor = factor.min(f64::from(max) / f64::from(width.max(1)));
        }
        if let Some(max) = self.max_height {
            factor = factor.min(f64::from(max) / f64::from(height.max(1)));
        }
        factor
    }
}

/// Compressed bytes plus anything the user should know about them.
#[derive(Debug, Clone)]
pub struct Compressed {
    pub data: Vec<u8>,
    pub notes: Vec<String>,
    /// `false` only when a target size was requested and could not be reached.
    pub target_met: bool,
}

#[derive(Debug, Clone)]
pub struct CompressReport {
    /// `None` when the file was left as it is because nothing would be gained.
    pub output: Option<PathBuf>,
    pub original_size: u64,
    pub compressed_size: u64,
    pub target_met: bool,
    pub notes: Vec<String>,
}

impl CompressReport {
    pub fn saved_bytes(&self) -> u64 {
        self.original_size.saturating_sub(self.compressed_size)
    }

    pub fn saved_percent(&self) -> f64 {
        if self.original_size == 0 {
            return 0.0;
        }
        self.saved_bytes() as f64 * 100.0 / self.original_size as f64
    }
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Pdf,
    Jpeg,
    Png,
    Webp,
}

fn detect(data: &[u8]) -> Result<Kind> {
    if data.starts_with(b"%PDF-") {
        Ok(Kind::Pdf)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Ok(Kind::Jpeg)
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok(Kind::Png)
    } else if data.len() > 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Ok(Kind::Webp)
    } else {
        Err(MorphError::UnsupportedFormat(
            "Compression supports PDF, JPEG, PNG and WebP files".into(),
        ))
    }
}

fn run_once(kind: Kind, data: &[u8], options: &CompressOptions) -> Result<Compressed> {
    match kind {
        Kind::Pdf => pdf::compress(data, options),
        Kind::Jpeg => image::compress_jpeg(data, options),
        Kind::Png => image::compress_png(data, options),
        Kind::Webp => image::compress_webp(data, options),
    }
}

/// Settings from best fidelity to smallest output: (quality, dpi, scale).
fn ladder(kind: Kind) -> &'static [(u8, u32, f32)] {
    match kind {
        Kind::Pdf => &[
            (85, 300, 1.0),
            (80, 220, 1.0),
            (75, 150, 1.0),
            (70, 130, 1.0),
            (65, 110, 1.0),
            (60, 96, 1.0),
            (50, 96, 1.0),
            (45, 80, 1.0),
            (40, 72, 1.0),
            (35, 60, 1.0),
            (25, 50, 1.0),
            (15, 36, 1.0),
        ],
        _ => &[
            (90, 0, 1.0),
            (85, 0, 1.0),
            (75, 0, 1.0),
            (65, 0, 1.0),
            (55, 0, 1.0),
            (45, 0, 1.0),
            (45, 0, 0.85),
            (40, 0, 0.7),
            (35, 0, 0.55),
            (30, 0, 0.45),
            (20, 0, 0.35),
            (15, 0, 0.3),
        ],
    }
}

/// Binary-searches the ladder for the highest fidelity result under `target`.
fn solve_target(
    kind: Kind,
    data: &[u8],
    options: &CompressOptions,
    target: u64,
) -> Result<Compressed> {
    let fits = |result: &Compressed| (result.data.len() as u64) < target;

    let lossless = run_once(kind, data, options)?;
    if fits(&lossless) {
        return Ok(lossless);
    }

    let steps = ladder(kind);
    let (mut low, mut high) = (0, steps.len());
    let mut best: Option<Compressed> = None;
    let mut smallest = lossless;

    while low < high {
        let mid = (low + high) / 2;
        let (quality, dpi, scale) = steps[mid];
        let mut attempt = options.clone();
        attempt.quality = Some(quality);
        attempt.dpi = (dpi > 0).then_some(dpi);
        attempt.scale = Some(scale.min(options.scale.unwrap_or(1.0)));

        let result = run_once(kind, data, &attempt)?;
        if fits(&result) {
            best = Some(result);
            high = mid;
        } else {
            if result.data.len() < smallest.data.len() {
                smallest = result;
            }
            low = mid + 1;
        }
    }

    Ok(best.unwrap_or_else(|| {
        smallest.target_met = false;
        smallest
    }))
}

pub struct CompressEngine;

impl CompressEngine {
    /// Compresses an in-memory file. The result may be larger than the input;
    /// [`Self::compress_file`] decides whether it is worth writing.
    pub fn compress_bytes(data: &[u8], options: &CompressOptions) -> Result<Compressed> {
        if data.is_empty() {
            return Err(MorphError::InvalidInput("File is empty".into()));
        }
        let kind = detect(data)?;
        match options.target_size {
            Some(target) => solve_target(kind, data, options, target),
            None => run_once(kind, data, options),
        }
    }

    /// Compresses `input` into `<name>_compressed.<ext>` (or the requested
    /// name). The source file is only replaced if it is named explicitly
    /// together with `overwrite`.
    pub fn compress_file(
        input: &Path,
        options: &CompressOptions,
        output: &OutputOptions,
    ) -> Result<CompressReport> {
        let metadata =
            fs::metadata(input).map_err(|_| MorphError::FileNotFound(input.to_path_buf()))?;
        if metadata.len() > MAX_INPUT_BYTES {
            return Err(MorphError::InvalidInput(
                "Files over 1 GB cannot be compressed".into(),
            ));
        }
        let data = fs::read(input)?;
        let original_size = data.len() as u64;

        let unchanged = |notes: Vec<String>, target_met| CompressReport {
            output: None,
            original_size,
            compressed_size: original_size,
            target_met,
            notes,
        };

        if let Some(target) = options.target_size {
            if original_size < target && !options.requires_output() {
                return Ok(unchanged(
                    vec!["Already under the target size".into()],
                    true,
                ));
            }
        }

        let result = Self::compress_bytes(&data, options)?;
        if result.data.len() as u64 >= original_size && !options.requires_output() {
            let mut notes = result.notes;
            notes.push("Already as small as these settings can make it".into());
            return Ok(unchanged(notes, result.target_met));
        }

        let extension = input
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("out")
            .to_string();
        let mut output = output.clone();
        if output.custom_filename.is_none() {
            let stem = input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("output");
            output.custom_filename = Some(format!("{}_compressed.{}", stem, extension));
        }

        let destination = std::path::absolute(OutputManager::resolve_destination(
            input, &extension, &output,
        )?)?;
        let staging = OutputManager::create_staging_file(
            destination.parent().unwrap_or_else(|| Path::new(".")),
        )?;
        staging.as_file().write_all(&result.data)?;
        let written = OutputManager::finalize_atomic(staging, &destination)?;

        Ok(CompressReport {
            output: Some(written),
            original_size,
            compressed_size: result.data.len() as u64,
            target_met: result.target_met,
            notes: result.notes,
        })
    }
}

/// Parses sizes such as `2MB`, `500kb` or `1048576`. Units are 1024-based.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let value: f64 = text[..split].parse().ok()?;
    let multiplier = match text[split..].trim() {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = value * multiplier;
    (bytes >= 1.0).then_some(bytes as u64)
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests;
