use crate::error::{MorphError, Result};
use crate::format::{Format, FormatCategory};
use crate::output::{OutputManager, OutputOptions};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct PdfEngine;

impl PdfEngine {
    /// Losslessly merges multiple PDF files into a single combined PDF document.
    pub fn merge_pdfs(input_paths: &[PathBuf], output_options: &OutputOptions) -> Result<PathBuf> {
        if input_paths.is_empty() {
            return Err(MorphError::InvalidInput(
                "No input PDF files provided for merge".into(),
            ));
        }

        let destination = if input_paths.len() > 1 {
            OutputManager::resolve_merge_destination(input_paths, "pdf", output_options)?
        } else {
            OutputManager::resolve_destination(&input_paths[0], "pdf", output_options)?
        };

        // If only 1 PDF is provided, copy/finalize directly
        if input_paths.len() == 1 {
            let staging = OutputManager::create_staging_file(
                destination.parent().unwrap_or_else(|| Path::new(".")),
            )?;
            std::fs::copy(&input_paths[0], staging.path())?;
            return OutputManager::finalize_atomic(staging, &destination);
        }

        let mut max_id = 1;
        let mut documents = Vec::new();

        for p in input_paths {
            let mut doc = Document::load(p).map_err(|e| {
                MorphError::PdfError(format!("Failed to load PDF '{}': {}", p.display(), e))
            })?;
            // Pages may inherit Resources/MediaBox/etc. from intermediate page-tree
            // nodes that are skipped below. Materialize them on the pages first.
            materialize_inherited_page_attributes(&mut doc);
            doc.renumber_objects_with(max_id);
            max_id = doc.max_id + 1;
            documents.push(doc);
        }

        let mut merged_doc = Document::with_version("1.7");
        let mut pages_obj_ids = Vec::new();

        for doc in &documents {
            let pages = doc.get_pages();
            for (_page_num, object_id) in pages {
                pages_obj_ids.push(object_id);
            }

            for (object_id, object) in &doc.objects {
                // Copy all objects except the root Catalog and Pages tree
                if let Ok(dict) = object.as_dict() {
                    let type_name = dict.get(b"Type").and_then(|o| o.as_name()).unwrap_or(b"");
                    if type_name == b"Catalog" || type_name == b"Pages" {
                        continue;
                    }
                }
                merged_doc.objects.insert(*object_id, object.clone());
            }
        }

        // Create new Pages dictionary
        let pages_id = (max_id, 0);
        max_id += 1;
        let catalog_id = (max_id, 0);

        let count = pages_obj_ids.len() as i64;
        let kids_array = Object::Array(
            pages_obj_ids
                .iter()
                .map(|&id| Object::Reference(id))
                .collect(),
        );

        let mut pages_dict = lopdf::Dictionary::new();
        pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
        pages_dict.set("Count", Object::Integer(count));
        pages_dict.set("Kids", kids_array);

        merged_doc
            .objects
            .insert(pages_id, Object::Dictionary(pages_dict));

        // Update parent reference in all pages to the new Pages dictionary
        for &page_id in &pages_obj_ids {
            if let Ok(page_obj) = merged_doc.get_object_mut(page_id) {
                if let Ok(page_dict) = page_obj.as_dict_mut() {
                    page_dict.set("Parent", Object::Reference(pages_id));
                }
            }
        }

        // Create Catalog dictionary
        let mut catalog_dict = lopdf::Dictionary::new();
        catalog_dict.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog_dict.set("Pages", Object::Reference(pages_id));

        merged_doc
            .objects
            .insert(catalog_id, Object::Dictionary(catalog_dict));
        merged_doc
            .trailer
            .set("Root", Object::Reference(catalog_id));

        // Preserve the first document's /Info dictionary (title, author, etc.).
        if let Some(info_id) = documents
            .first()
            .and_then(|doc| doc.trailer.get(b"Info").ok())
            .and_then(|info| info.as_reference().ok())
        {
            merged_doc.trailer.set("Info", Object::Reference(info_id));
        }

        merged_doc.max_id = max_id;

        let staging = OutputManager::create_staging_file(
            destination.parent().unwrap_or_else(|| Path::new(".")),
        )?;

        merged_doc
            .save(staging.path())
            .map_err(|e| MorphError::PdfError(format!("Failed to save merged PDF: {}", e)))?;

        OutputManager::finalize_atomic(staging, &destination)
    }

    /// Rotate specific pages by degrees (90, 180, 270) losslessly.
    pub fn rotate_pages(
        input_path: &Path,
        pages_to_rotate: &[u32],
        degrees: i32,
        output_options: &OutputOptions,
    ) -> Result<PathBuf> {
        let destination = OutputManager::resolve_destination(input_path, "pdf", output_options)?;

        let mut doc = Document::load(input_path).map_err(|e| {
            MorphError::PdfError(format!(
                "Failed to load PDF '{}': {}",
                input_path.display(),
                e
            ))
        })?;

        let pages = doc.get_pages();
        let rotate_all = pages_to_rotate.is_empty();

        for (&page_num, &page_id) in &pages {
            if rotate_all || pages_to_rotate.contains(&page_num) {
                if let Ok(page_obj) = doc.get_object_mut(page_id) {
                    if let Ok(page_dict) = page_obj.as_dict_mut() {
                        let current_rot = page_dict
                            .get(b"Rotate")
                            .and_then(|r| r.as_i64())
                            .unwrap_or(0);
                        let mut new_rot = (current_rot + degrees as i64) % 360;
                        if new_rot < 0 {
                            new_rot += 360;
                        }
                        page_dict.set("Rotate", Object::Integer(new_rot));
                    }
                }
            }
        }

        let staging = OutputManager::create_staging_file(
            destination.parent().unwrap_or_else(|| Path::new(".")),
        )?;

        doc.save(staging.path())
            .map_err(|e| MorphError::PdfError(format!("Failed to save rotated PDF: {}", e)))?;

        OutputManager::finalize_atomic(staging, &destination)
    }

    /// Delete specific 1-based page numbers from a PDF document.
    pub fn delete_pages(
        input_path: &Path,
        pages_to_delete: &[u32],
        output_options: &OutputOptions,
    ) -> Result<PathBuf> {
        let destination = OutputManager::resolve_destination(input_path, "pdf", output_options)?;

        let mut doc = Document::load(input_path).map_err(|e| {
            MorphError::PdfError(format!(
                "Failed to load PDF '{}': {}",
                input_path.display(),
                e
            ))
        })?;

        doc.delete_pages(pages_to_delete);

        let staging = OutputManager::create_staging_file(
            destination.parent().unwrap_or_else(|| Path::new(".")),
        )?;

        doc.save(staging.path()).map_err(|e| {
            MorphError::PdfError(format!("Failed to save PDF after page deletion: {}", e))
        })?;

        OutputManager::finalize_atomic(staging, &destination)
    }

    /// Reorder or extract pages according to a sequence of 1-based page numbers.
    ///
    /// The page tree is rebuilt as a single flat `/Pages` root. Inherited page
    /// attributes are materialized before the tree is detached, so documents with
    /// nested page-tree nodes remain valid. Pages not listed are removed.
    pub fn reorder_pages(
        input_path: &Path,
        new_order: &[u32],
        output_options: &OutputOptions,
    ) -> Result<PathBuf> {
        if new_order.is_empty() {
            return Err(MorphError::InvalidInput(
                "Page order cannot be empty".into(),
            ));
        }

        let destination = OutputManager::resolve_destination(input_path, "pdf", output_options)?;

        let mut doc = Document::load(input_path).map_err(|e| {
            MorphError::PdfError(format!(
                "Failed to load PDF '{}': {}",
                input_path.display(),
                e
            ))
        })?;

        let existing_pages = doc.get_pages();
        let mut ordered_ids = Vec::with_capacity(new_order.len());

        for &page_num in new_order {
            if let Some(&id) = existing_pages.get(&page_num) {
                ordered_ids.push(id);
            } else {
                return Err(MorphError::PdfError(format!(
                    "Requested page {} does not exist in PDF '{}' (total pages: {})",
                    page_num,
                    input_path.display(),
                    existing_pages.len()
                )));
            }
        }

        rebuild_page_tree(&mut doc, &ordered_ids, true)?;

        let staging = OutputManager::create_staging_file(
            destination.parent().unwrap_or_else(|| Path::new(".")),
        )?;

        doc.save(staging.path())
            .map_err(|e| MorphError::PdfError(format!("Failed to save reordered PDF: {}", e)))?;

        OutputManager::finalize_atomic(staging, &destination)
    }

    /// Returns the total page count of a PDF document.
    pub fn page_count(path: &Path) -> Result<usize> {
        let doc = Document::load(path).map_err(|e| {
            MorphError::PdfError(format!("Failed to load PDF '{}': {}", path.display(), e))
        })?;
        Ok(doc.get_pages().len())
    }

    /// Extracts text snippet from a specific page of a PDF document.
    pub fn extract_page_text(path: &Path, page: u32) -> Result<String> {
        let doc = Document::load(path).map_err(|e| {
            MorphError::PdfError(format!("Failed to load PDF '{}': {}", path.display(), e))
        })?;
        let text = doc.extract_text(&[page]).unwrap_or_default();
        Ok(text)
    }

    /// Extracts text snippets for all pages in a single fast in-memory pass.
    pub fn extract_all_page_snippets(path: &Path) -> std::collections::HashMap<u32, String> {
        let mut snippets = std::collections::HashMap::new();
        if let Ok(doc) = Document::load(path) {
            let page_count = doc.get_pages().len();
            for page in 1..=page_count as u32 {
                if let Ok(text) = doc.extract_text(&[page]) {
                    let clean = text.trim().chars().take(280).collect::<String>();
                    if !clean.is_empty() {
                        snippets.insert(page, clean);
                    }
                }
            }
        }
        snippets
    }

    /// Universally assembles a single PDF document from an arbitrary list of PageSpecs.
    /// Can seamlessly combine, reorder, rotate, and merge pages from multiple PDFs and images.
    ///
    /// This builds the output entirely in memory: source PDFs are loaded once and
    /// page objects are copied directly into the result, so no per-page temporary
    /// files are written.
    pub fn assemble_document(
        pages: &[PageSpec],
        output_options: &OutputOptions,
    ) -> Result<PathBuf> {
        Self::assemble_document_with_progress(pages, output_options, |_, _| true)
    }

    /// Same as [`Self::assemble_document`], but reports progress and supports
    /// cancellation. `progress(done, total)` is called before each page; returning
    /// `false` cancels the operation with [`MorphError::Cancelled`].
    pub fn assemble_document_with_progress<F>(
        pages: &[PageSpec],
        output_options: &OutputOptions,
        mut progress: F,
    ) -> Result<PathBuf>
    where
        F: FnMut(usize, usize) -> bool,
    {
        if pages.is_empty() {
            return Err(MorphError::InvalidInput(
                "No pages provided for document assembly".into(),
            ));
        }

        let sources: Vec<PathBuf> = pages.iter().map(|p| p.source_path.clone()).collect();
        let destination = if pages.len() > 1 {
            OutputManager::resolve_merge_destination(&sources, "pdf", output_options)?
        } else {
            OutputManager::resolve_destination(&pages[0].source_path, "pdf", output_options)?
        };

        let mut doc = Document::with_version("1.7");
        let mut next_id: u32 = 1;

        let pages_root_id: ObjectId = (next_id, 0);
        next_id += 1;
        let catalog_id: ObjectId = (next_id, 0);
        next_id += 1;

        let mut pages_root = Dictionary::new();
        pages_root.set("Type", Object::Name(b"Pages".to_vec()));
        pages_root.set("Kids", Object::Array(Vec::new()));
        pages_root.set("Count", Object::Integer(0));
        doc.objects
            .insert(pages_root_id, Object::Dictionary(pages_root));

        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", Object::Reference(pages_root_id));
        doc.objects.insert(catalog_id, Object::Dictionary(catalog));
        doc.trailer.set("Root", Object::Reference(catalog_id));

        // Load each distinct source PDF once and renumber its objects into the
        // output document's id space.
        let mut imported_sources: HashMap<PathBuf, Document> = HashMap::new();
        let mut ordered_page_ids: Vec<ObjectId> = Vec::with_capacity(pages.len());
        let total = pages.len();

        for (index, spec) in pages.iter().enumerate() {
            if !progress(index, total) {
                return Err(MorphError::Cancelled);
            }

            let page_id = if spec.is_image {
                append_image_page(
                    &mut doc,
                    &mut next_id,
                    pages_root_id,
                    &spec.source_path,
                    spec.rotation,
                )?
            } else {
                if !imported_sources.contains_key(&spec.source_path) {
                    let mut source = Document::load(&spec.source_path).map_err(|e| {
                        MorphError::PdfError(format!(
                            "Failed to load PDF '{}': {}",
                            spec.source_path.display(),
                            e
                        ))
                    })?;

                    materialize_inherited_page_attributes(&mut source);
                    source.renumber_objects_with(next_id);
                    next_id = source.max_id + 1;

                    for (object_id, object) in &source.objects {
                        if let Ok(dict) = object.as_dict() {
                            let type_name =
                                dict.get(b"Type").and_then(|o| o.as_name()).unwrap_or(b"");
                            if type_name == b"Catalog" || type_name == b"Pages" {
                                continue;
                            }
                        }
                        doc.objects.insert(*object_id, object.clone());
                    }

                    imported_sources.insert(spec.source_path.clone(), source);
                }

                let source = imported_sources.get(&spec.source_path).ok_or_else(|| {
                    MorphError::PdfError(format!(
                        "Failed to import '{}'",
                        spec.source_path.display()
                    ))
                })?;

                let source_page_id = source
                    .get_pages()
                    .get(&spec.page_number)
                    .copied()
                    .ok_or_else(|| {
                        MorphError::PdfError(format!(
                            "Requested page {} does not exist in PDF '{}'",
                            spec.page_number,
                            spec.source_path.display()
                        ))
                    })?;

                let mut page_dict = source
                    .get_object(source_page_id)
                    .and_then(|object| object.as_dict())
                    .map_err(|e| {
                        MorphError::PdfError(format!(
                            "Page {} of '{}' is not a dictionary: {}",
                            spec.page_number,
                            spec.source_path.display(),
                            e
                        ))
                    })?
                    .clone();

                page_dict.set("Type", Object::Name(b"Page".to_vec()));
                page_dict.set("Parent", Object::Reference(pages_root_id));

                let current_rotation = page_dict
                    .get(b"Rotate")
                    .and_then(|value| value.as_i64())
                    .unwrap_or(0);
                let new_rotation = normalize_rotation(current_rotation + spec.rotation as i64);
                if new_rotation == 0 {
                    page_dict.remove(b"Rotate");
                } else {
                    page_dict.set("Rotate", Object::Integer(new_rotation));
                }

                let new_page_id: ObjectId = (next_id, 0);
                next_id += 1;
                doc.objects
                    .insert(new_page_id, Object::Dictionary(page_dict));
                new_page_id
            };

            ordered_page_ids.push(page_id);
        }

        {
            let root = doc.get_dictionary_mut(pages_root_id).map_err(|e| {
                MorphError::PdfError(format!("Failed to finalize page tree: {}", e))
            })?;
            root.set(
                "Kids",
                Object::Array(
                    ordered_page_ids
                        .iter()
                        .map(|&id| Object::Reference(id))
                        .collect(),
                ),
            );
            root.set("Count", Object::Integer(ordered_page_ids.len() as i64));
        }

        doc.max_id = next_id;

        // Remove the original (now unreferenced) page objects from imported sources.
        doc.prune_objects();

        let staging = OutputManager::create_staging_file(
            destination.parent().unwrap_or_else(|| Path::new(".")),
        )?;

        doc.save(staging.path())
            .map_err(|e| MorphError::PdfError(format!("Failed to save assembled PDF: {}", e)))?;

        let _ = progress(total, total);
        OutputManager::finalize_atomic(staging, &destination)
    }

    /// Merges an arbitrary list of files (PDFs, images, documents) into a single PDF document in the specified order.
    pub fn merge_all_files(
        input_paths: &[PathBuf],
        output_options: &OutputOptions,
    ) -> Result<PathBuf> {
        if input_paths.is_empty() {
            return Err(MorphError::InvalidInput(
                "No input files provided for merge".into(),
            ));
        }

        if input_paths.len() == 1 {
            let fmt =
                crate::detection::detect_format_from_path(&input_paths[0]).unwrap_or(Format::Pdf);
            if fmt == Format::Pdf {
                return Self::merge_pdfs(input_paths, output_options);
            } else if fmt.category() == FormatCategory::Image {
                return crate::engines::image::ImageEngine::images_to_pdf(
                    input_paths,
                    output_options,
                );
            } else {
                return crate::engines::document::DocumentEngine::convert_to_pdf(
                    &input_paths[0],
                    output_options,
                );
            }
        }

        // Check if all files are images or all files are PDFs
        let mut all_images = true;
        let mut all_pdfs = true;

        for p in input_paths {
            let fmt = crate::detection::detect_format_from_path(p).unwrap_or(Format::Pdf);
            if fmt.category() != FormatCategory::Image {
                all_images = false;
            }
            if fmt != Format::Pdf {
                all_pdfs = false;
            }
        }

        if all_images {
            return crate::engines::image::ImageEngine::images_to_pdf(input_paths, output_options);
        }

        if all_pdfs {
            return Self::merge_pdfs(input_paths, output_options);
        }

        // Mixed files: assemble using PageSpec
        let mut specs = Vec::new();
        let temp_dir = tempfile::tempdir()?;
        let mut _temp_converted_pdfs = Vec::new();

        for (i, p) in input_paths.iter().enumerate() {
            let fmt = crate::detection::detect_format_from_path(p).unwrap_or(Format::Pdf);

            if fmt == Format::Pdf {
                let count = Self::page_count(p)?;
                for page_num in 1..=count as u32 {
                    specs.push(PageSpec {
                        source_path: p.clone(),
                        page_number: page_num,
                        is_image: false,
                        rotation: 0,
                    });
                }
            } else if fmt.category() == FormatCategory::Image {
                specs.push(PageSpec {
                    source_path: p.clone(),
                    page_number: 1,
                    is_image: true,
                    rotation: 0,
                });
            } else {
                // Document format (DOCX, etc.): convert to temp PDF first
                let temp_pdf = temp_dir.path().join(format!("doc_{:04}.pdf", i));
                let temp_opts = OutputOptions {
                    overwrite: true,
                    custom_output_dir: Some(temp_dir.path().to_path_buf()),
                    custom_filename: Some(format!("doc_{:04}.pdf", i)),
                };
                let converted =
                    crate::engines::document::DocumentEngine::convert_to_pdf(p, &temp_opts)?;
                let count = Self::page_count(&converted)?;
                for page_num in 1..=count as u32 {
                    specs.push(PageSpec {
                        source_path: temp_pdf.clone(),
                        page_number: page_num,
                        is_image: false,
                        rotation: 0,
                    });
                }
                _temp_converted_pdfs.push(converted);
            }
        }

        Self::assemble_document(&specs, output_options)
    }
}

/// Normalizes any rotation into the canonical 0/90/180/270 range.
fn normalize_rotation(degrees: i64) -> i64 {
    let normalized = degrees % 360;
    if normalized < 0 {
        normalized + 360
    } else {
        normalized
    }
}

/// Page attributes that may be inherited from ancestor `/Pages` nodes.
const INHERITABLE_PAGE_KEYS: &[&[u8]] = &[
    b"Resources",
    b"MediaBox",
    b"CropBox",
    b"BleedBox",
    b"TrimBox",
    b"ArtBox",
    b"Rotate",
    b"UserUnit",
];

fn inherited_page_value(doc: &Document, page_id: ObjectId, key: &[u8]) -> Option<Object> {
    let mut current = Some(page_id);
    let mut depth = 0;

    while let Some(id) = current {
        if depth > 64 {
            break;
        }

        let dict = match doc.get_object(id).and_then(|object| object.as_dict()) {
            Ok(dict) => dict,
            Err(_) => break,
        };

        if let Ok(value) = dict.get(key) {
            return Some(value.clone());
        }

        current = dict
            .get(b"Parent")
            .ok()
            .and_then(|parent| parent.as_reference().ok());
        depth += 1;
    }

    None
}

/// Copies inherited page attributes down onto each page so the page tree can be
/// flattened without losing `/Resources`, `/MediaBox`, `/Rotate`, etc.
fn materialize_inherited_page_attributes(doc: &mut Document) {
    let page_ids: Vec<ObjectId> = doc.get_pages().values().copied().collect();

    for page_id in page_ids {
        let inherited: Vec<(&[u8], Object)> = INHERITABLE_PAGE_KEYS
            .iter()
            .filter_map(|&key| inherited_page_value(doc, page_id, key).map(|value| (key, value)))
            .collect();

        if let Ok(page) = doc
            .get_object_mut(page_id)
            .and_then(|object| object.as_dict_mut())
        {
            for (key, value) in inherited {
                if !page.has(key) {
                    page.set(key, value);
                }
            }
        }
    }
}

fn root_pages_id(doc: &Document) -> Result<ObjectId> {
    doc.catalog()
        .and_then(|catalog| catalog.get(b"Pages"))
        .and_then(|pages| pages.as_reference())
        .map_err(|e| MorphError::PdfError(format!("PDF has no valid page-tree root: {}", e)))
}

fn collect_page_tree_ids(doc: &Document, id: ObjectId, out: &mut Vec<ObjectId>, depth: usize) {
    if depth > 64 {
        return;
    }

    let dict = match doc.get_dictionary(id) {
        Ok(dict) => dict,
        Err(_) => return,
    };

    let is_pages = dict
        .get(b"Type")
        .and_then(|object| object.as_name())
        .map(|name| name == b"Pages")
        .unwrap_or(false);

    if !is_pages {
        return;
    }

    out.push(id);

    if let Ok(kids) = dict.get(b"Kids").and_then(|kids| kids.as_array()) {
        for kid in kids {
            if let Ok(kid_id) = kid.as_reference() {
                collect_page_tree_ids(doc, kid_id, out, depth + 1);
            }
        }
    }
}

/// Flattens the page tree to a single `/Pages` root with `ordered_ids` as kids.
/// When `keep_only` is true, pages not present in `ordered_ids` are removed.
fn rebuild_page_tree(doc: &mut Document, ordered_ids: &[ObjectId], keep_only: bool) -> Result<()> {
    let root_id = root_pages_id(doc)?;

    // Materialize inherited attributes before detaching pages from their parents.
    materialize_inherited_page_attributes(doc);

    let old_page_ids: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    let mut old_tree_ids = Vec::new();
    collect_page_tree_ids(doc, root_id, &mut old_tree_ids, 0);

    {
        let root = doc
            .get_dictionary_mut(root_id)
            .map_err(|e| MorphError::PdfError(format!("Failed to access page-tree root: {}", e)))?;
        root.set("Type", Object::Name(b"Pages".to_vec()));
        root.set(
            "Kids",
            Object::Array(
                ordered_ids
                    .iter()
                    .map(|&id| Object::Reference(id))
                    .collect(),
            ),
        );
        root.set("Count", Object::Integer(ordered_ids.len() as i64));
        root.remove(b"Parent");
    }

    for &page_id in ordered_ids {
        if let Ok(page) = doc
            .get_object_mut(page_id)
            .and_then(|object| object.as_dict_mut())
        {
            page.set("Parent", Object::Reference(root_id));
        }
    }

    if keep_only {
        let keep: HashSet<ObjectId> = ordered_ids.iter().copied().collect();
        for page_id in old_page_ids {
            if !keep.contains(&page_id) {
                doc.delete_object(page_id);
            }
        }
    }

    // Remove intermediate `/Pages` nodes now that the tree is flat.
    for id in old_tree_ids {
        if id != root_id {
            doc.delete_object(id);
        }
    }

    // Drop content streams and resources that are no longer reachable.
    doc.prune_objects();
    Ok(())
}

/// Appends a single image as a page to an in-progress PDF document.
fn append_image_page(
    doc: &mut Document,
    next_id: &mut u32,
    parent_id: ObjectId,
    path: &Path,
    rotation: i32,
) -> Result<ObjectId> {
    let file_bytes = std::fs::read(path)?;
    let is_jpeg = file_bytes.len() >= 3 && &file_bytes[0..3] == b"\xFF\xD8\xFF";

    let (width, height, image_object, mask_object) = if is_jpeg {
        let (width, height) = image::ImageReader::open(path)
            .map_err(|e| MorphError::ImageError(e.to_string()))?
            .into_dimensions()
            .map_err(|e| MorphError::ImageError(e.to_string()))?;

        let mut dict = Dictionary::new();
        dict.set("Type", Object::Name(b"XObject".to_vec()));
        dict.set("Subtype", Object::Name(b"Image".to_vec()));
        dict.set("Width", Object::Integer(width as i64));
        dict.set("Height", Object::Integer(height as i64));
        dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
        dict.set("BitsPerComponent", Object::Integer(8));
        dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));

        let stream = Stream::new(dict, file_bytes).with_compression(false);
        (width, height, Object::Stream(stream), None)
    } else {
        let img = crate::engines::image::open_image_limited(path)?;
        let width = img.width();
        let height = img.height();

        let (rgb_bytes, mask_bytes) = if img.color().has_alpha() {
            let rgba = img.to_rgba8();
            let mut rgb = Vec::with_capacity((width * height * 3) as usize);
            let mut mask = Vec::with_capacity((width * height) as usize);
            for pixel in rgba.pixels() {
                rgb.push(pixel[0]);
                rgb.push(pixel[1]);
                rgb.push(pixel[2]);
                mask.push(pixel[3]);
            }
            (rgb, Some(mask))
        } else {
            (img.to_rgb8().into_raw(), None)
        };

        let compressed_rgb = miniz_oxide::deflate::compress_to_vec_zlib(&rgb_bytes, 6);
        let mut dict = Dictionary::new();
        dict.set("Type", Object::Name(b"XObject".to_vec()));
        dict.set("Subtype", Object::Name(b"Image".to_vec()));
        dict.set("Width", Object::Integer(width as i64));
        dict.set("Height", Object::Integer(height as i64));
        dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
        dict.set("BitsPerComponent", Object::Integer(8));
        dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));

        let image = Object::Stream(Stream::new(dict, compressed_rgb).with_compression(false));

        let mask = mask_bytes.map(|bytes| {
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 6);
            let mut dict = Dictionary::new();
            dict.set("Type", Object::Name(b"XObject".to_vec()));
            dict.set("Subtype", Object::Name(b"Image".to_vec()));
            dict.set("Width", Object::Integer(width as i64));
            dict.set("Height", Object::Integer(height as i64));
            dict.set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
            dict.set("BitsPerComponent", Object::Integer(8));
            dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
            Object::Stream(Stream::new(dict, compressed).with_compression(false))
        });

        (width, height, image, mask)
    };

    let image_id: ObjectId = (*next_id, 0);
    *next_id += 1;
    doc.objects.insert(image_id, image_object);

    if let Some(mask) = mask_object {
        let mask_id: ObjectId = (*next_id, 0);
        *next_id += 1;
        doc.objects.insert(mask_id, mask);

        if let Some(Object::Stream(stream)) = doc.objects.get_mut(&image_id) {
            stream.dict.set("SMask", Object::Reference(mask_id));
        }
    }

    // Content stream scales the unit image to the full page box.
    let content = format!(
        "q\n{} 0 0 {} 0 0 cm\n/Im0 Do\nQ\n",
        width as f32, height as f32
    );
    let mut content_stream = Stream::new(Dictionary::new(), content.into_bytes());
    let _ = content_stream.compress();
    let content_id: ObjectId = (*next_id, 0);
    *next_id += 1;
    doc.objects
        .insert(content_id, Object::Stream(content_stream));

    let mut xobjects = Dictionary::new();
    xobjects.set("Im0", Object::Reference(image_id));
    let mut resources = Dictionary::new();
    resources.set("XObject", Object::Dictionary(xobjects));

    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(parent_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(width as i64),
            Object::Integer(height as i64),
        ]),
    );
    page.set("Resources", Object::Dictionary(resources));
    page.set("Contents", Object::Reference(content_id));

    let page_rotation = normalize_rotation(rotation as i64);
    if page_rotation != 0 {
        page.set("Rotate", Object::Integer(page_rotation));
    }

    let page_id: ObjectId = (*next_id, 0);
    *next_id += 1;
    doc.objects.insert(page_id, Object::Dictionary(page));

    Ok(page_id)
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageSpec {
    pub source_path: PathBuf,
    pub page_number: u32,
    pub is_image: bool,
    pub rotation: i32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    /// Builds a 3-page PDF whose pages live under two intermediate `/Pages`
    /// nodes, with `/Resources` only on those intermediate nodes (inherited).
    fn build_nested_pdf(path: &Path) {
        let mut doc = Document::with_version("1.7");

        let pages_root: ObjectId = (1, 0);
        let pages_a: ObjectId = (2, 0);
        let pages_b: ObjectId = (3, 0);
        let page_ids = [(4, 0), (5, 0), (6, 0)];
        let content_ids = [(7, 0), (8, 0), (9, 0)];
        let catalog_id: ObjectId = (10, 0);
        let labels = ["A", "B", "C"];

        for (content_id, label) in content_ids.iter().zip(labels.iter()) {
            let mut stream = Stream::new(
                Dictionary::new(),
                format!("BT /F1 12 Tf 72 720 Td ({}) Tj ET", label).into_bytes(),
            );
            let _ = stream.compress();
            doc.objects.insert(*content_id, Object::Stream(stream));
        }

        for (index, page_id) in page_ids.iter().enumerate() {
            let parent = if index == 0 { pages_a } else { pages_b };
            let mut page = Dictionary::new();
            page.set("Type", Object::Name(b"Page".to_vec()));
            page.set("Parent", Object::Reference(parent));
            page.set("Contents", Object::Reference(content_ids[index]));
            page.set(
                "MediaBox",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(612),
                    Object::Integer(792),
                ]),
            );
            doc.objects.insert(*page_id, Object::Dictionary(page));
        }

        let mut shared_resources = Dictionary::new();
        shared_resources.set("Font", Object::Dictionary(Dictionary::new()));

        let mut node_a = Dictionary::new();
        node_a.set("Type", Object::Name(b"Pages".to_vec()));
        node_a.set("Parent", Object::Reference(pages_root));
        node_a.set("Count", Object::Integer(1));
        node_a.set("Kids", Object::Array(vec![Object::Reference(page_ids[0])]));
        node_a.set("Resources", Object::Dictionary(shared_resources.clone()));
        doc.objects.insert(pages_a, Object::Dictionary(node_a));

        let mut node_b = Dictionary::new();
        node_b.set("Type", Object::Name(b"Pages".to_vec()));
        node_b.set("Parent", Object::Reference(pages_root));
        node_b.set("Count", Object::Integer(2));
        node_b.set(
            "Kids",
            Object::Array(vec![
                Object::Reference(page_ids[1]),
                Object::Reference(page_ids[2]),
            ]),
        );
        node_b.set("Resources", Object::Dictionary(shared_resources));
        doc.objects.insert(pages_b, Object::Dictionary(node_b));

        let mut root = Dictionary::new();
        root.set("Type", Object::Name(b"Pages".to_vec()));
        root.set("Count", Object::Integer(3));
        root.set(
            "Kids",
            Object::Array(vec![Object::Reference(pages_a), Object::Reference(pages_b)]),
        );
        doc.objects.insert(pages_root, Object::Dictionary(root));

        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", Object::Reference(pages_root));
        doc.objects.insert(catalog_id, Object::Dictionary(catalog));
        doc.trailer.set("Root", Object::Reference(catalog_id));
        doc.max_id = 10;
        doc.save(path).unwrap();
    }

    fn output_options(name: &str) -> OutputOptions {
        OutputOptions {
            custom_filename: Some(name.to_string()),
            ..Default::default()
        }
    }

    fn page_label(doc: &Document, page_number: u32) -> String {
        let page_id = doc.get_pages()[&page_number];
        String::from_utf8_lossy(&doc.get_page_content(page_id).unwrap()).to_string()
    }

    #[test]
    fn test_reorder_flattens_nested_page_tree() {
        let temp = tempdir().unwrap();
        let input = temp.path().join("nested.pdf");
        build_nested_pdf(&input);

        let output =
            PdfEngine::reorder_pages(&input, &[3, 1, 2], &output_options("reordered.pdf")).unwrap();

        let doc = Document::load(&output).unwrap();
        assert_eq!(doc.get_pages().len(), 3);

        assert!(page_label(&doc, 1).contains("(C)"));
        assert!(page_label(&doc, 2).contains("(A)"));
        assert!(page_label(&doc, 3).contains("(B)"));

        let root_id = root_pages_id(&doc).unwrap();
        for page_id in doc.get_pages().values() {
            let page = doc.get_dictionary(*page_id).unwrap();
            assert_eq!(
                page.get(b"Parent").unwrap().as_reference().unwrap(),
                root_id
            );
            // Inherited Resources must have been materialized onto the page.
            assert!(page.has(b"Resources"));
        }
    }

    #[test]
    fn test_reorder_extracts_single_page() {
        let temp = tempdir().unwrap();
        let input = temp.path().join("nested.pdf");
        build_nested_pdf(&input);

        let output = PdfEngine::reorder_pages(&input, &[2], &output_options("page2.pdf")).unwrap();
        let doc = Document::load(&output).unwrap();

        assert_eq!(doc.get_pages().len(), 1);
        let text = page_label(&doc, 1);
        assert!(text.contains("(B)"));
        assert!(!text.contains("(A)"));
    }

    #[test]
    fn test_assemble_document_preserves_order_rotation_and_duplicates() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("first.pdf");
        let second = temp.path().join("second.pdf");
        build_nested_pdf(&first);
        build_nested_pdf(&second);

        let specs = vec![
            PageSpec {
                source_path: first.clone(),
                page_number: 2,
                is_image: false,
                rotation: 90,
            },
            PageSpec {
                source_path: second.clone(),
                page_number: 1,
                is_image: false,
                rotation: 0,
            },
            PageSpec {
                source_path: first.clone(),
                page_number: 2,
                is_image: false,
                rotation: 0,
            },
        ];

        let output =
            PdfEngine::assemble_document(&specs, &output_options("assembled.pdf")).unwrap();
        let doc = Document::load(&output).unwrap();

        assert_eq!(doc.get_pages().len(), 3);
        assert!(page_label(&doc, 1).contains("(B)"));
        assert!(page_label(&doc, 2).contains("(A)"));
        assert!(page_label(&doc, 3).contains("(B)"));

        let pages = doc.get_pages();
        let first_page = doc.get_dictionary(*pages.get(&1).unwrap()).unwrap();
        assert_eq!(first_page.get(b"Rotate").unwrap().as_i64().unwrap(), 90);
        assert!(first_page.has(b"Resources"));

        // The duplicated page must be a distinct page object.
        assert_ne!(pages.get(&1).unwrap(), pages.get(&3).unwrap());
    }

    #[test]
    fn test_assemble_document_can_be_cancelled() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("first.pdf");
        build_nested_pdf(&first);

        let specs: Vec<PageSpec> = (1..=3)
            .map(|page_number| PageSpec {
                source_path: first.clone(),
                page_number,
                is_image: false,
                rotation: 0,
            })
            .collect();

        let target = temp.path().join("cancelled.pdf");
        let options = OutputOptions {
            custom_output_dir: Some(temp.path().to_path_buf()),
            custom_filename: Some("cancelled.pdf".to_string()),
            overwrite: true,
        };

        let mut seen = 0;
        let result =
            PdfEngine::assemble_document_with_progress(&specs, &options, |done, _total| {
                seen = done;
                done < 1
            });

        assert!(matches!(result, Err(MorphError::Cancelled)));
        assert_eq!(seen, 1);
        assert!(!target.exists());
    }

    #[test]
    fn test_merge_preserves_inherited_resources() {
        let temp = tempdir().unwrap();
        let first = temp.path().join("first.pdf");
        let second = temp.path().join("second.pdf");
        build_nested_pdf(&first);
        build_nested_pdf(&second);

        let output =
            PdfEngine::merge_pdfs(&[first, second], &output_options("merged.pdf")).unwrap();
        let doc = Document::load(&output).unwrap();

        assert_eq!(doc.get_pages().len(), 6);
        for page_id in doc.get_pages().values() {
            let page = doc.get_dictionary(*page_id).unwrap();
            assert!(page.has(b"Resources"));
            assert!(page.has(b"MediaBox"));
        }

        // Ensure the merge output is a readable file on disk.
        assert!(fs::metadata(&output).unwrap().len() > 0);
    }
}
