//! `morph compress`.

use crate::windows::{coordinate_batch, Notifier};
use crate::{parse_output_arg, usage_error, write_line, EXIT_CONVERSION};
use morph_core::{format_size, parse_size, CompressEngine, CompressOptions, OutputOptions, Preset};
use std::path::PathBuf;

struct Request {
    inputs: Vec<PathBuf>,
    options: CompressOptions,
    output: OutputOptions,
    notify: bool,
    preset_name: String,
}

fn parse(args: &[String]) -> Request {
    let mut inputs = Vec::new();
    let mut preset = Preset::Lossless;
    let mut preset_name = "lossless".to_string();
    let mut overrides = CompressOptions::default();
    let mut output = OutputOptions::default();
    let mut custom_output = None;
    let mut notify = true;

    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .unwrap_or_else(|| usage_error(&format!("Error: {} requires a value.", arg)))
        };
        let number = |text: &str, min: u32, max: u32| {
            text.parse::<u32>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .unwrap_or_else(|| {
                    usage_error(&format!(
                        "Error: {} must be a whole number from {} to {}.",
                        arg, min, max
                    ))
                })
        };
        match arg.as_str() {
            "--preset" => {
                let name = value();
                preset = Preset::parse(name).unwrap_or_else(|| {
                    usage_error("Error: --preset must be lossless, email, web or max.")
                });
                preset_name = name.to_ascii_lowercase();
            }
            "--target-size" => {
                let text = value();
                overrides.target_size = Some(parse_size(text).unwrap_or_else(|| {
                    usage_error("Error: --target-size must look like 2MB or 500KB.")
                }));
            }
            "--quality" => overrides.quality = Some(number(value(), 1, 100) as u8),
            "--dpi" => overrides.dpi = Some(number(value(), 18, 1200)),
            "--max-width" => overrides.max_width = Some(number(value(), 1, 20_000)),
            "--max-height" => overrides.max_height = Some(number(value(), 1, 20_000)),
            "--scale" => {
                let factor = value()
                    .parse::<f32>()
                    .ok()
                    .filter(|f| *f > 0.0 && *f <= 1.0);
                overrides.scale = Some(factor.unwrap_or_else(|| {
                    usage_error("Error: --scale must be above 0 and at most 1.")
                }));
            }
            "--grayscale" => overrides.grayscale = true,
            "--monochrome" => overrides.monochrome = true,
            "--strip-metadata" => overrides.strip_metadata = true,
            "--output" => custom_output = Some(PathBuf::from(value())),
            "--overwrite" => output.overwrite = true,
            "--no-notify" => notify = false,
            other if other.starts_with("--") => {
                usage_error(&format!("Error: Unknown option '{}'.", other))
            }
            other => inputs.push(PathBuf::from(other)),
        }
    }

    if inputs.is_empty() {
        usage_error("Error: Missing input file path.");
    }
    if let Some(path) = custom_output {
        let (directory, file) = parse_output_arg(&path);
        if file.is_some() && inputs.len() > 1 {
            usage_error("Error: With several inputs, --output must be a folder.");
        }
        output.custom_output_dir = directory;
        output.custom_filename = file;
    }

    // Explicit flags win over the preset.
    let base = CompressOptions::from_preset(preset);
    let options = CompressOptions {
        quality: overrides.quality.or(base.quality),
        dpi: overrides.dpi.or(base.dpi),
        strip_metadata: overrides.strip_metadata || base.strip_metadata,
        ..overrides
    };

    Request {
        inputs,
        options,
        output,
        notify,
        preset_name,
    }
}

pub fn handle(args: &[String]) {
    let mut request = parse(args);

    // Explorer starts one process per selected file; gather them into one run.
    if request.inputs.len() == 1 {
        let tag = format!("compress-{}", request.preset_name);
        match coordinate_batch(&request.inputs[0], &tag) {
            Some(batch) => request.inputs = batch,
            None => std::process::exit(0),
        }
    }

    write_line(
        &format!(
            "{:<40} {:>12} {:>12}  {}",
            "File", "Original", "Compressed", "Saved"
        ),
        false,
    );

    let (mut saved, mut written, mut failures) = (0u64, 0usize, Vec::new());
    for input in &request.inputs {
        let name = input
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| input.display().to_string());
        match CompressEngine::compress_file(input, &request.options, &request.output) {
            Ok(report) => {
                let change = if report.compressed_size <= report.original_size {
                    format!(
                        "{} ({:.0}%)",
                        format_size(report.saved_bytes()),
                        report.saved_percent()
                    )
                } else {
                    "grew".to_string()
                };
                write_line(
                    &format!(
                        "{:<40} {:>12} {:>12}  {}",
                        name,
                        format_size(report.original_size),
                        format_size(report.compressed_size),
                        change
                    ),
                    false,
                );
                if let Some(path) = &report.output {
                    write_line(&format!("  -> {}", path.display()), false);
                    saved += report.saved_bytes();
                    written += 1;
                }
                for note in &report.notes {
                    write_line(&format!("  note: {}", note), false);
                }
                if !report.target_met {
                    failures.push(format!("{}: could not reach the target size", name));
                }
            }
            Err(e) => failures.push(format!("{}: {}", name, e)),
        }
    }

    for failure in &failures {
        write_line(&format!("Error: {}", failure), true);
    }
    if request.notify {
        if let Some(first) = failures.first() {
            Notifier::send_notification("Morph - Compression Problem", first);
        } else if written == 0 {
            Notifier::send_notification("Morph - Nothing to Compress", "Already optimized");
        } else {
            Notifier::send_notification(
                "Morph - Compression Complete",
                &format!("Saved {} across {} file(s)", format_size(saved), written),
            );
        }
    }
    if !failures.is_empty() {
        std::process::exit(EXIT_CONVERSION);
    }
}
