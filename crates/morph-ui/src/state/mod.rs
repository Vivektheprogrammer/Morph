use eframe::egui;
use morph_core::detect_format_from_path;
use morph_core::engines::pdf::PdfEngine;
use morph_core::format::{Format, FormatCategory};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug, PartialEq)]
pub struct PageItem {
    pub id: usize,
    pub original_page_num: u32,
    pub source_file: PathBuf,
    pub rotation_degrees: i32,
    pub is_image: bool,
    pub thumbnail_path: Option<PathBuf>,
    pub highres_path: Option<PathBuf>,
    pub text_snippet: Option<String>,
}

#[derive(Clone, Debug)]
pub struct EditorHistory {
    pub pages: Vec<PageItem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertPosition {
    Start,
    AfterSelected,
    End,
}

/// Where a missing cache image can be produced from. When the cached PNG has not
/// been written yet, the texture worker renders it directly from the PDF page
/// instead of waiting for another process or thread to create it.
#[derive(Clone, Debug)]
pub struct PdfPageSource {
    pub pdf_path: PathBuf,
    pub page_number: u32,
    pub dpi: u16,
}

#[derive(Clone, Debug)]
pub struct TextureRequest {
    pub id: usize,
    pub path: PathBuf,
    pub is_preview: bool,
    pub source: Option<PdfPageSource>,
}

/// Represents the isolated, dedicated state of an open document in a tab.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct DocumentState {
    pub id: usize,
    pub file_path: PathBuf,
    pub file_name: String,
    pub is_image: bool,
    pub pages: Vec<PageItem>,
    pub selected_page_index: Option<usize>,
    pub history: Vec<EditorHistory>,
    pub history_index: usize,
    pub zoom: f32,
    pub visual_rotation: f32,
    pub scroll_y: f32,
    pub next_page_id: usize,
}

impl DocumentState {
    pub fn new(id: usize, file_path: PathBuf, is_image: bool, pages: Vec<PageItem>) -> Self {
        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("document.pdf")
            .to_string();
        let selected = if pages.is_empty() { None } else { Some(0) };
        let initial_history = vec![EditorHistory {
            pages: pages.clone(),
        }];
        let max_id = pages.iter().map(|p| p.id).max().unwrap_or(0);

        Self {
            id,
            file_path,
            file_name,
            is_image,
            pages,
            selected_page_index: selected,
            history: initial_history,
            history_index: 1,
            zoom: 1.0,
            visual_rotation: 0.0,
            scroll_y: 0.0,
            next_page_id: max_id + 1,
        }
    }

    pub fn save_history(&mut self) {
        if self.history_index < self.history.len() {
            self.history.truncate(self.history_index);
        }
        self.history.push(EditorHistory {
            pages: self.pages.clone(),
        });
        self.history_index = self.history.len();
    }

    pub fn undo(&mut self) -> bool {
        if self.history_index > 1 {
            self.history_index -= 1;
            self.pages = self.history[self.history_index - 1].pages.clone();
            if let Some(idx) = self.selected_page_index {
                if idx >= self.pages.len() && !self.pages.is_empty() {
                    self.selected_page_index = Some(self.pages.len() - 1);
                }
            }
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if self.history_index < self.history.len() {
            self.history_index += 1;
            self.pages = self.history[self.history_index - 1].pages.clone();
            if let Some(idx) = self.selected_page_index {
                if idx >= self.pages.len() && !self.pages.is_empty() {
                    self.selected_page_index = Some(self.pages.len() - 1);
                }
            }
            true
        } else {
            false
        }
    }

    pub fn can_undo(&self) -> bool {
        self.history_index > 1
    }

    pub fn can_redo(&self) -> bool {
        self.history_index < self.history.len()
    }
}

#[derive(Clone, Debug)]
pub enum FileLoadRequest {
    OpenDocuments {
        files: Vec<PathBuf>,
        start_doc_id: usize,
        start_page_id: usize,
        cache_dir: PathBuf,
    },
    InsertPages {
        doc_id: usize,
        files: Vec<PathBuf>,
        insert_index: usize,
        start_page_id: usize,
        cache_dir: PathBuf,
    },
}

#[allow(dead_code)]
pub enum BackgroundEvent {
    DocumentLoaded {
        doc_id: usize,
        file_path: PathBuf,
        is_image: bool,
        pages: Vec<PageItem>,
    },
    PagesInserted {
        doc_id: usize,
        insert_index: usize,
        pages: Vec<PageItem>,
    },
    TextureDecoded {
        id: usize,
        is_preview: bool,
        image: egui::ColorImage,
    },
    TextureFailed {
        id: usize,
        is_preview: bool,
        message: String,
    },
}

pub fn hash_path(path: &Path) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut s = DefaultHasher::new();
    path.to_string_lossy().hash(&mut s);
    s.finish()
}

/// Longest pixel edge for a rendered PDF page. Bounds memory use even when a
/// document declares an absurd page size.
const MAX_RENDER_DIMENSION: u32 = 4096;

/// Shared root for all cached previews/thumbnails.
pub fn get_cache_root() -> PathBuf {
    std::env::temp_dir().join("morph_thumbs")
}

/// Per-process cache directory. Keeping each process in its own directory means
/// two Morph windows never overwrite or delete each other's rendered pages.
pub fn get_cache_dir() -> PathBuf {
    let root = get_cache_root();
    let dir = root.join(format!("pid-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    // Prune directories left behind by processes that crashed or were killed.
    static PRUNED: OnceLock<()> = OnceLock::new();
    PRUNED.get_or_init(|| {
        let now = std::time::SystemTime::now();
        let max_age = std::time::Duration::from_secs(24 * 60 * 60);
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_current = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name == format!("pid-{}", std::process::id()))
                    .unwrap_or(false);
                if is_current {
                    continue;
                }

                let stale = entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .map(|age| age > max_age)
                    .unwrap_or(false);

                if stale {
                    if path.is_dir() {
                        let _ = std::fs::remove_dir_all(&path);
                    } else {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        }
    });

    dir
}

/// Deletes every file in this process's cache directory.
pub fn cleanup_cache_dir() {
    let dir = get_cache_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Renders one PDF page to a PNG using the in-process pdfium renderer.
///
/// The library is embedded in the binary at build time, so this works for every
/// user without Python, PyMuPDF, or a separately installed PDF engine.
pub fn render_pdf_page_to_png(
    pdf_path: &Path,
    page_number: u32,
    dpi: u16,
    destination: &Path,
) -> Result<(), String> {
    if page_number == 0 {
        return Err("page numbers are 1-based".to_string());
    }

    let bytes = std::fs::read(pdf_path)
        .map_err(|e| format!("failed to read '{}': {}", pdf_path.display(), e))?;

    let pdfium =
        pdfium_embed::Pdfium::instance().map_err(|e| format!("pdfium init failed: {}", e))?;

    let rendered = pdfium
        .render_page(&bytes, page_number - 1, dpi, MAX_RENDER_DIMENSION)
        .map_err(|e| {
            format!(
                "failed to render page {} of '{}': {}",
                page_number,
                pdf_path.display(),
                e
            )
        })?;

    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create '{}': {}", parent.display(), e))?;
    }

    // Write to a sibling temp file and rename, so a reader never sees a
    // half-written PNG.
    let temp_path = destination.with_extension("png.tmp");
    image::save_buffer_with_format(
        &temp_path,
        rendered.image.as_raw(),
        rendered.image.width(),
        rendered.image.height(),
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| format!("failed to write '{}': {}", temp_path.display(), e))?;

    std::fs::rename(&temp_path, destination).map_err(|e| {
        let _ = std::fs::remove_file(&temp_path);
        format!(
            "failed to move '{}' into place: {}",
            destination.display(),
            e
        )
    })?;

    Ok(())
}

/// Returns the page count, preferring the cheap lopdf parse and falling back to
/// pdfium for documents lopdf cannot read.
fn pdf_page_count(path: &Path) -> Option<u32> {
    if let Ok(count) = PdfEngine::page_count(path) {
        return Some(count as u32);
    }

    let bytes = std::fs::read(path).ok()?;
    let pdfium = pdfium_embed::Pdfium::instance().ok()?;
    pdfium.num_pages(&bytes).ok()
}

fn decode_texture(req: &TextureRequest) -> Result<egui::ColorImage, String> {
    let path = req.path.clone();

    if !path.exists() {
        match &req.source {
            Some(source) => {
                render_pdf_page_to_png(&source.pdf_path, source.page_number, source.dpi, &path)?;
            }
            None => {
                return Err(format!("cached image '{}' is missing", path.display()));
            }
        }
    }

    let img = image::open(&path)
        .map_err(|e| format!("failed to decode '{}': {}", path.display(), e))?
        .to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        size,
        &img.into_raw(),
    ))
}

/// Spawns the dedicated asynchronous worker threads:
/// 1. Texture workers: render PDF pages and decode cached images off the UI thread
/// 2. Asynchronous file loader channel (inspects page counts and organizes
///    multi-document state without freezing the UI)
pub fn spawn_workers() -> (
    Sender<TextureRequest>,
    Sender<FileLoadRequest>,
    Receiver<BackgroundEvent>,
) {
    let (event_tx, event_rx) = channel::<BackgroundEvent>();

    // Texture workers. pdfium serializes its own calls internally, but decoding
    // PNGs runs in parallel, and a slow page never blocks the others.
    let (texture_tx, texture_rx) = channel::<TextureRequest>();
    let texture_rx = Arc::new(Mutex::new(texture_rx));
    for _ in 0..3 {
        let rx = texture_rx.clone();
        let tex_event_tx = event_tx.clone();
        std::thread::spawn(move || loop {
            let req = match rx.lock() {
                Ok(guard) => guard.recv(),
                Err(_) => return,
            };

            let req = match req {
                Ok(req) => req,
                Err(_) => return,
            };

            match decode_texture(&req) {
                Ok(image) => {
                    let _ = tex_event_tx.send(BackgroundEvent::TextureDecoded {
                        id: req.id,
                        is_preview: req.is_preview,
                        image,
                    });
                }
                Err(message) => {
                    let _ = tex_event_tx.send(BackgroundEvent::TextureFailed {
                        id: req.id,
                        is_preview: req.is_preview,
                        message,
                    });
                }
            }
        });
    }

    // File Loader worker (loads documents and page counts off the UI thread)
    let (file_tx, file_rx) = channel::<FileLoadRequest>();
    let file_event_tx = event_tx.clone();

    std::thread::spawn(move || {
        while let Ok(req) = file_rx.recv() {
            match req {
                FileLoadRequest::OpenDocuments {
                    files,
                    start_doc_id,
                    start_page_id,
                    cache_dir,
                } => {
                    let mut doc_id_counter = start_doc_id;
                    let mut page_id_counter = start_page_id;

                    for path in files {
                        if !path.exists() {
                            continue;
                        }

                        let fmt = detect_format_from_path(&path).unwrap_or(Format::Pdf);
                        let path_hash = hash_path(&path);
                        let this_doc_id = doc_id_counter;
                        doc_id_counter += 1;

                        if fmt == Format::Pdf {
                            if let Some(count) = pdf_page_count(&path) {
                                let mut pages = Vec::with_capacity(count as usize);
                                for page_num in 1..=count {
                                    let thumb_file = cache_dir
                                        .join(format!("thumb_{:016x}_{}.png", path_hash, page_num));
                                    let page_file = cache_dir
                                        .join(format!("page_{:016x}_{}.png", path_hash, page_num));

                                    pages.push(PageItem {
                                        id: page_id_counter,
                                        original_page_num: page_num,
                                        source_file: path.clone(),
                                        rotation_degrees: 0,
                                        is_image: false,
                                        thumbnail_path: Some(thumb_file),
                                        highres_path: Some(page_file),
                                        text_snippet: None,
                                    });
                                    page_id_counter += 1;
                                }

                                let _ = file_event_tx.send(BackgroundEvent::DocumentLoaded {
                                    doc_id: this_doc_id,
                                    file_path: path.clone(),
                                    is_image: false,
                                    pages,
                                });
                            }
                        } else if fmt.category() == FormatCategory::Image {
                            let thumb_file =
                                cache_dir.join(format!("img_thumb_{:016x}.png", path_hash));
                            if !thumb_file.exists() {
                                if let Ok(img) =
                                    morph_core::engines::image::open_image_limited(&path)
                                {
                                    let thumb = img.thumbnail(320, 440);
                                    let _ = thumb.save(&thumb_file);
                                }
                            }

                            let thumb_opt = if thumb_file.exists() {
                                Some(thumb_file)
                            } else {
                                Some(path.clone())
                            };

                            let pages = vec![PageItem {
                                id: page_id_counter,
                                original_page_num: 1,
                                source_file: path.clone(),
                                rotation_degrees: 0,
                                is_image: true,
                                thumbnail_path: thumb_opt,
                                highres_path: Some(path.clone()),
                                text_snippet: None,
                            }];
                            page_id_counter += 1;

                            let _ = file_event_tx.send(BackgroundEvent::DocumentLoaded {
                                doc_id: this_doc_id,
                                file_path: path.clone(),
                                is_image: true,
                                pages,
                            });
                        }
                    }
                }
                FileLoadRequest::InsertPages {
                    doc_id,
                    files,
                    insert_index,
                    start_page_id,
                    cache_dir,
                } => {
                    let mut page_id_counter = start_page_id;
                    let mut inserted_pages = Vec::new();

                    for path in files {
                        if !path.exists() {
                            continue;
                        }

                        let fmt = detect_format_from_path(&path).unwrap_or(Format::Pdf);
                        let path_hash = hash_path(&path);

                        if fmt == Format::Pdf {
                            if let Some(count) = pdf_page_count(&path) {
                                for page_num in 1..=count {
                                    let thumb_file = cache_dir
                                        .join(format!("thumb_{:016x}_{}.png", path_hash, page_num));
                                    let page_file = cache_dir
                                        .join(format!("page_{:016x}_{}.png", path_hash, page_num));

                                    inserted_pages.push(PageItem {
                                        id: page_id_counter,
                                        original_page_num: page_num,
                                        source_file: path.clone(),
                                        rotation_degrees: 0,
                                        is_image: false,
                                        thumbnail_path: Some(thumb_file),
                                        highres_path: Some(page_file),
                                        text_snippet: None,
                                    });
                                    page_id_counter += 1;
                                }
                            }
                        } else if fmt.category() == FormatCategory::Image {
                            let thumb_file =
                                cache_dir.join(format!("img_thumb_{:016x}.png", path_hash));
                            if !thumb_file.exists() {
                                if let Ok(img) =
                                    morph_core::engines::image::open_image_limited(&path)
                                {
                                    let thumb = img.thumbnail(320, 440);
                                    let _ = thumb.save(&thumb_file);
                                }
                            }

                            let thumb_opt = if thumb_file.exists() {
                                Some(thumb_file)
                            } else {
                                Some(path.clone())
                            };

                            inserted_pages.push(PageItem {
                                id: page_id_counter,
                                original_page_num: 1,
                                source_file: path.clone(),
                                rotation_degrees: 0,
                                is_image: true,
                                thumbnail_path: thumb_opt,
                                highres_path: Some(path.clone()),
                                text_snippet: None,
                            });
                            page_id_counter += 1;
                        }
                    }

                    let _ = file_event_tx.send(BackgroundEvent::PagesInserted {
                        doc_id,
                        insert_index,
                        pages: inserted_pages,
                    });
                }
            }
        }
    });

    (texture_tx, file_tx, event_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_dir_is_process_specific() {
        let dir = get_cache_dir();
        assert!(dir.exists());
        assert_eq!(
            dir.file_name().and_then(|n| n.to_str()),
            Some(format!("pid-{}", std::process::id()).as_str())
        );
        assert!(dir.starts_with(get_cache_root()));
    }

    #[test]
    fn hash_path_is_stable() {
        let path = Path::new("C:/docs/example.pdf");
        assert_eq!(hash_path(path), hash_path(path));
        assert_ne!(hash_path(path), hash_path(Path::new("C:/docs/other.pdf")));
    }
}
