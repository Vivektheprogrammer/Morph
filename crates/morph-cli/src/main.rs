#![windows_subsystem = "windows"]

mod compress;
mod windows;

use morph_core::engines::image::ImageEngine;
use morph_core::engines::pdf::PdfEngine;
use morph_core::format::Format;
use morph_core::output::OutputOptions;
use morph_core::{detect_format_from_path, ConversionRegistry};
use std::env;
use std::path::{Path, PathBuf};
use windows::{coordinate_batch, ContextMenuManager, Notifier};

/// Exit codes used by the CLI so scripts and agents can branch on failures.
const EXIT_USAGE: i32 = 2;
const EXIT_CONVERSION: i32 = 4;

/// Writes a line to the inherited stdout/stderr handle. When Morph is launched
/// by Explorer there is no console, so fall back to `CONOUT$` only if the
/// standard handle is unavailable.
fn write_line(message: &str, is_error: bool) {
    use std::io::Write;

    let result = if is_error {
        let mut handle = std::io::stderr();
        writeln!(handle, "{}", message).and_then(|_| handle.flush())
    } else {
        let mut handle = std::io::stdout();
        writeln!(handle, "{}", message).and_then(|_| handle.flush())
    };

    #[cfg(windows)]
    if result.is_err() {
        // No usable standard handle (for example, launched from Explorer).
        // Attach to the parent console when one exists, then write directly.
        use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
        if let Ok(mut conout) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = writeln!(conout, "{}", message);
        }
    }

    #[cfg(not(windows))]
    let _ = result;
}

macro_rules! log_info {
    ($($arg:tt)*) => {{
        write_line(&format!($($arg)*), false);
    }};
}

macro_rules! log_err {
    ($($arg:tt)*) => {{
        write_line(&format!($($arg)*), true);
    }};
}

fn usage_error(message: &str) -> ! {
    log_err!("{}", message);
    std::process::exit(EXIT_USAGE);
}

fn print_help() {
    log_info!(
        r#"Morph - Lightweight, Offline-First Universal File Utility (v{})

USAGE:
    morph convert <files...> --to <format> [options]
    morph merge <files...> [--output <path>] [options]
    morph compress <files...> [--preset <lossless|email|web|max>] [options]
    morph pdf rotate <file> --degrees <90|180|270> [--pages <1,2,...>]
    morph pdf delete <file> --pages <1,2,...>
    morph edit <file>
    morph register
    morph unregister
    morph status

OPTIONS:
    --to <format>          Target format (pdf, png, jpg, webp, bmp, tiff)
    --quality <1-100>      Output quality for lossy formats (default: 85)
    --output <path>        Custom output directory or filename
    --overwrite            Overwrite destination if it already exists
    --no-notify            Suppress native Windows toast notifications

COMPRESS OPTIONS (PDF, JPEG, PNG, WebP; default preset: lossless):
    --target-size <size>   Get strictly under a size such as 2MB or 500KB
    --quality <1-100>      JPEG/WebP quality, overriding the preset
    --dpi <number>         Downsample PDF images above this resolution
    --grayscale            Convert images to grayscale
    --monochrome           Black and white, for scanned text (PDF and PNG)
    --strip-metadata       Remove author, camera, location and similar data
    --max-width <px>       Limit image width
    --max-height <px>      Limit image height
    --scale <0-1>          Resize images by a factor

EXAMPLES:
    morph convert document.png --to pdf
    morph convert page1.png page2.jpg page3.webp --to pdf
    morph convert document.docx --to pdf
    morph convert photo.png --to jpg --quality 90
    morph merge page1.png page2.jpg page3.png --output combined.pdf
    morph pdf rotate scan.pdf --degrees 90
    morph compress report.pdf --preset email
    morph compress scan.pdf --target-size 2MB
    morph register
"#,
        morph_core::version()
    );
}

fn main() {
    #[cfg(windows)]
    unsafe {
        // If run from a console/terminal (PowerShell or cmd), attach to it so CLI output works.
        // If launched by File Explorer, this fails silently with NO console window appearing!
        windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        );
    }

    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_help();
        return;
    }

    match args[1].as_str() {
        "convert" => handle_convert(&args[2..]),
        "compress" => compress::handle(&args[2..]),
        "merge" => handle_merge(&args[2..]),
        "pdf" => handle_pdf(&args[2..]),
        "edit" => handle_edit(&args[2..]),
        "register" => handle_register(),
        "unregister" => handle_unregister(),
        "status" => handle_status(),
        "help" | "--help" | "-h" => print_help(),
        other => {
            log_err!("Unknown command: '{}'. Run 'morph help' for usage.", other);
            std::process::exit(EXIT_USAGE);
        }
    }
}

fn parse_output_arg(output_path: &Path) -> (Option<PathBuf>, Option<String>) {
    if output_path.is_dir() {
        (Some(output_path.to_path_buf()), None)
    } else if output_path.extension().is_some() {
        let parent = output_path
            .parent()
            .map(|p| p.to_path_buf())
            .filter(|p| !p.as_os_str().is_empty());
        let file_name = output_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string());
        (parent, file_name)
    } else {
        (Some(output_path.to_path_buf()), None)
    }
}

fn handle_convert(args: &[String]) {
    if args.is_empty() {
        usage_error("Error: Missing input file path.");
    }

    let mut raw_inputs = Vec::new();
    let mut target_ext = String::new();
    let mut quality = None;
    let mut overwrite = false;
    let mut custom_output = None;
    let mut notify = true;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--to" => {
                if i + 1 >= args.len() {
                    usage_error("Error: --to requires a target format (e.g. --to pdf).");
                }
                target_ext = args[i + 1].clone();
                i += 1;
            }
            "--quality" => {
                if i + 1 >= args.len() {
                    usage_error("Error: --quality requires a value between 1 and 100.");
                }
                quality = match args[i + 1].parse::<u8>() {
                    Ok(value) if (1..=100).contains(&value) => Some(value),
                    _ => usage_error("Error: --quality must be an integer between 1 and 100."),
                };
                i += 1;
            }
            "--output" => {
                if i + 1 >= args.len() {
                    usage_error("Error: --output requires a path.");
                }
                custom_output = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--overwrite" => overwrite = true,
            "--no-notify" => notify = false,
            other if other.starts_with("--") => {
                usage_error(&format!("Error: Unknown option '{}'.", other));
            }
            other => {
                raw_inputs.push(PathBuf::from(other));
            }
        }
        i += 1;
    }

    if raw_inputs.is_empty() {
        usage_error("Error: Missing input file path.");
    }

    if target_ext.is_empty() {
        usage_error("Error: Target format must be specified with --to <format>.");
    }

    let target_format = match Format::from_extension(&target_ext) {
        Some(f) => f,
        None => {
            usage_error(&format!(
                "Error: Unsupported target format '{}'.",
                target_ext
            ));
        }
    };

    // If single file input and target is PDF, check for Windows Explorer multi-select batch coordination
    let input_paths = if raw_inputs.len() == 1 && target_format == Format::Pdf {
        match coordinate_batch(&raw_inputs[0], "convert_pdf") {
            Some(batch) => batch,
            None => {
                // Sibling process in Explorer multi-select batch: file has been queued for leader.
                std::process::exit(0);
            }
        }
    } else {
        raw_inputs
    };

    let (custom_dir, custom_file) = match custom_output {
        Some(ref p) => parse_output_arg(p),
        None => (None, None),
    };

    let output_options = OutputOptions {
        custom_output_dir: custom_dir,
        overwrite,
        custom_filename: custom_file,
    };

    // If target is PDF and we have multiple files (either from CLI or Explorer batch), merge them!
    if target_format == Format::Pdf && input_paths.len() > 1 {
        log_info!(
            "Merging {} files into a single PDF document in selection order...",
            input_paths.len()
        );
        for (idx, p) in input_paths.iter().enumerate() {
            log_info!("  [{}] {}", idx + 1, p.display());
        }

        match PdfEngine::merge_all_files(&input_paths, &output_options) {
            Ok(out_path) => {
                log_info!("Success: Generated '{}'", out_path.display());
                if notify {
                    let file_name = out_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("merged.pdf");
                    Notifier::send_notification(
                        "Morph - Merge Complete",
                        &format!("Merged {} files into {}", input_paths.len(), file_name),
                    );
                }
            }
            Err(e) => {
                log_err!("Conversion error: {}", e);
                if notify {
                    Notifier::send_notification("Morph - Conversion Failed", &format!("{}", e));
                }
                std::process::exit(EXIT_CONVERSION);
            }
        }
        return;
    }

    // Otherwise, process each file
    for input_path in &input_paths {
        let source_format = match detect_format_from_path(input_path) {
            Ok(f) => f,
            Err(e) => {
                log_err!(
                    "Error detecting input format for '{}': {}",
                    input_path.display(),
                    e
                );
                if notify {
                    Notifier::send_notification("Morph Conversion Failed", &format!("{}", e));
                }
                if input_paths.len() == 1 {
                    std::process::exit(EXIT_CONVERSION);
                }
                continue;
            }
        };

        log_info!(
            "Converting '{}' ({}) -> {}...",
            input_path.display(),
            source_format,
            target_format
        );

        let result = if target_format == Format::Pdf {
            match source_format {
                Format::Docx | Format::Doc | Format::Odt | Format::Rtf | Format::Txt => {
                    morph_core::DocumentEngine::convert_to_pdf(input_path, &output_options)
                }
                Format::Pdf => {
                    PdfEngine::merge_all_files(std::slice::from_ref(input_path), &output_options)
                }
                _ => ImageEngine::images_to_pdf(std::slice::from_ref(input_path), &output_options),
            }
        } else {
            ImageEngine::convert_image(input_path, &target_format, quality, &output_options)
        };

        match result {
            Ok(out_path) => {
                log_info!("Success: Generated '{}'", out_path.display());
                if notify {
                    let file_name = out_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("output");
                    Notifier::send_notification(
                        "Morph - Conversion Complete",
                        &format!("Saved to {}", file_name),
                    );
                }
            }
            Err(e) => {
                log_err!("Conversion error for '{}': {}", input_path.display(), e);
                if notify {
                    Notifier::send_notification("Morph - Conversion Failed", &format!("{}", e));
                }
                if input_paths.len() == 1 {
                    std::process::exit(EXIT_CONVERSION);
                }
            }
        }
    }
}

fn handle_merge(args: &[String]) {
    if args.is_empty() {
        usage_error("Error: No input files provided for merge.");
    }

    let mut raw_inputs = Vec::new();
    let mut custom_output = None;
    let mut overwrite = false;
    let mut notify = true;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--output" => {
                if i + 1 >= args.len() {
                    usage_error("Error: --output requires a path.");
                }
                custom_output = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--overwrite" => overwrite = true,
            "--no-notify" => notify = false,
            other if other.starts_with("--") => {
                usage_error(&format!("Error: Unknown option '{}'.", other));
            }
            other => {
                raw_inputs.push(PathBuf::from(other));
            }
        }
        i += 1;
    }

    if raw_inputs.is_empty() {
        usage_error("Error: No valid input files specified.");
    }

    let input_paths = if raw_inputs.len() == 1 {
        match coordinate_batch(&raw_inputs[0], "merge") {
            Some(batch) => batch,
            None => std::process::exit(0),
        }
    } else {
        raw_inputs
    };

    let (custom_dir, custom_file) = match custom_output {
        Some(ref p) => parse_output_arg(p),
        None => (None, None),
    };

    let output_options = OutputOptions {
        custom_output_dir: custom_dir,
        overwrite,
        custom_filename: custom_file,
    };

    log_info!(
        "Merging {} files into single PDF in selection order...",
        input_paths.len()
    );
    for (idx, p) in input_paths.iter().enumerate() {
        log_info!("  [{}] {}", idx + 1, p.display());
    }

    let result = PdfEngine::merge_all_files(&input_paths, &output_options);

    match result {
        Ok(out_path) => {
            log_info!("Success: Created '{}'", out_path.display());
            if notify {
                let name = out_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("merged.pdf");
                Notifier::send_notification(
                    "Morph - Merge Complete",
                    &format!("Merged {} files into {}", input_paths.len(), name),
                );
            }
        }
        Err(e) => {
            log_err!("Merge error: {}", e);
            if notify {
                Notifier::send_notification("Morph - Merge Failed", &format!("{}", e));
            }
            std::process::exit(EXIT_CONVERSION);
        }
    }
}

fn parse_page_list(raw: &str) -> Vec<u32> {
    let mut pages = Vec::new();
    for token in raw.split(',') {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed.parse::<u32>() {
            Ok(page) if page > 0 => pages.push(page),
            _ => usage_error(&format!("Error: Invalid page number '{}'.", trimmed)),
        }
    }

    if pages.is_empty() {
        usage_error("Error: --pages requires at least one page number.");
    }

    pages
}

fn handle_pdf(args: &[String]) {
    if args.is_empty() {
        usage_error("Error: Missing PDF subcommand. Use 'morph pdf rotate' or 'morph pdf delete'.");
    }

    match args[0].as_str() {
        "rotate" => {
            if args.len() < 2 {
                usage_error("Error: Missing PDF file path for rotation.");
            }
            let file_path = PathBuf::from(&args[1]);
            let mut degrees = 90;
            let mut pages = Vec::new();
            let mut overwrite = false;

            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--degrees" => {
                        if i + 1 >= args.len() {
                            usage_error("Error: --degrees requires a value.");
                        }
                        degrees = args[i + 1].parse::<i32>().unwrap_or_else(|_| {
                            usage_error("Error: --degrees must be an integer.")
                        });
                        i += 1;
                    }
                    "--pages" => {
                        if i + 1 >= args.len() {
                            usage_error("Error: --pages requires a comma-separated list.");
                        }
                        pages = parse_page_list(&args[i + 1]);
                        i += 1;
                    }
                    "--overwrite" => overwrite = true,
                    other => usage_error(&format!("Error: Unknown option '{}'.", other)),
                }
                i += 1;
            }

            let options = OutputOptions {
                overwrite,
                ..Default::default()
            };

            match PdfEngine::rotate_pages(&file_path, &pages, degrees, &options) {
                Ok(out) => {
                    log_info!("Success: Rotated PDF saved as '{}'", out.display());
                    Notifier::send_notification(
                        "Morph - PDF Rotated",
                        "Pages successfully rotated",
                    );
                }
                Err(e) => {
                    log_err!("Rotation error: {}", e);
                    std::process::exit(EXIT_CONVERSION);
                }
            }
        }
        "delete" => {
            if args.len() < 2 {
                usage_error("Error: Missing PDF file path.");
            }
            let file_path = PathBuf::from(&args[1]);
            let mut pages = Vec::new();
            let mut overwrite = false;

            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--pages" => {
                        if i + 1 >= args.len() {
                            usage_error("Error: --pages requires a comma-separated list.");
                        }
                        pages = parse_page_list(&args[i + 1]);
                        i += 1;
                    }
                    "--overwrite" => overwrite = true,
                    other => usage_error(&format!("Error: Unknown option '{}'.", other)),
                }
                i += 1;
            }

            if pages.is_empty() {
                usage_error("Error: Specify pages to delete with --pages <1,2,...>");
            }

            let options = OutputOptions {
                overwrite,
                ..Default::default()
            };

            match PdfEngine::delete_pages(&file_path, &pages, &options) {
                Ok(out) => {
                    log_info!(
                        "Success: Saved PDF after deleting pages as '{}'",
                        out.display()
                    );
                    Notifier::send_notification(
                        "Morph - Pages Deleted",
                        "Pages successfully removed",
                    );
                }
                Err(e) => {
                    log_err!("Error: {}", e);
                    std::process::exit(EXIT_CONVERSION);
                }
            }
        }
        other => {
            log_err!("Unknown PDF command '{}'", other);
            std::process::exit(EXIT_USAGE);
        }
    }
}

fn handle_edit(args: &[String]) {
    if args.is_empty() {
        usage_error("Error: Missing file path for editor.");
    }
    let raw_path = PathBuf::from(&args[0]);

    let file_paths = match coordinate_batch(&raw_path, "edit") {
        Some(batch) => batch,
        None => std::process::exit(0),
    };

    // Check if morph-ui executable exists beside current executable
    let current_exe = env::current_exe().unwrap_or_else(|_| PathBuf::from("morph.exe"));
    let ui_exe = current_exe.with_file_name("morph-ui.exe");

    if ui_exe.exists() {
        let mut cmd = std::process::Command::new(ui_exe);
        for p in &file_paths {
            cmd.arg(p);
        }
        let _ = cmd.spawn();
    } else {
        log_info!(
            "Morph Editor requested for {} file(s). (Popup UI will open when morph-ui is built)",
            file_paths.len()
        );
    }
}

fn handle_register() {
    match ContextMenuManager::register_current_exe() {
        Ok(_) => {
            log_info!(
                "Success: Morph context menu successfully registered in Windows File Explorer."
            );
            log_info!("Right-click any supported image (.png, .jpg, .webp, .bmp, .tiff), document (.docx, .doc, .rtf, .odt), or PDF to access Morph actions!");
        }
        Err(e) => {
            log_err!("Failed to register context menu: {}", e);
            std::process::exit(1);
        }
    }
}

fn handle_unregister() {
    match ContextMenuManager::unregister() {
        Ok(_) => {
            log_info!(
                "Success: Morph context menu successfully removed from Windows File Explorer."
            );
        }
        Err(e) => {
            log_err!("Failed to unregister context menu: {}", e);
            std::process::exit(1);
        }
    }
}

fn handle_status() {
    log_info!("Morph Desktop Utility v{}", morph_core::version());
    log_info!("Offline capability: 100% Fully Offline (Zero Network / Cloud Dependency)");
    log_info!(
        "Context Menu Integration: {}",
        if ContextMenuManager::is_registered() {
            "Registered (Active in Windows File Explorer)"
        } else {
            "Not Registered (Run 'morph register' to enable)"
        }
    );

    let document_engine = if morph_core::DocumentEngine::is_msword_available() {
        "Microsoft Word"
    } else if morph_core::DocumentEngine::is_libreoffice_available().is_some() {
        "LibreOffice"
    } else {
        "Not available (install Word or LibreOffice for DOCX -> PDF)"
    };
    log_info!("Document conversion engine: {}", document_engine);

    let reg = ConversionRegistry::new();
    log_info!(
        "\nRegistered Conversion Capabilities ({} operations):",
        reg.operations().len()
    );
    for op in reg.operations() {
        log_info!(
            " - [{}] {} -> {:?}",
            op.name,
            op.description,
            op.target_format
        );
    }
}
