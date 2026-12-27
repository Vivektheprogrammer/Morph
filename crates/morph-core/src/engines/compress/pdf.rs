//! Structural PDF optimization and embedded image downsampling.

use super::{image::strip_jpeg, jpegtran, CompressOptions, Compressed};
use crate::error::{MorphError, Result};
use ::image::{imageops::FilterType, DynamicImage, GrayImage, ImageFormat, RgbImage};
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId, SaveOptions, Stream};
use std::collections::{BTreeMap, HashMap, HashSet};

const MAX_STREAM_BYTES: usize = 512 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 100_000_000;

pub(super) fn compress(data: &[u8], options: &CompressOptions) -> Result<Compressed> {
    let mut doc = Document::load_mem(data)
        .map_err(|e| MorphError::PdfError(format!("Failed to load PDF: {}", e)))?;
    if doc.is_encrypted() || doc.trailer.get(b"Encrypt").is_ok() {
        return Err(MorphError::PdfError(
            "Encrypted PDFs cannot be compressed. Remove the password first.".into(),
        ));
    }
    let page_count = doc.get_pages().len();
    let mut notes = Vec::new();

    if doc.objects.values().any(|o| {
        o.as_dict()
            .is_ok_and(|d| d.has(b"ByteRange") && d.has(b"Contents"))
    }) {
        notes.push("This PDF is digitally signed; the copy's signature will not verify".into());
    }

    if options.quality.is_some()
        || options.dpi.is_some()
        || options.grayscale
        || options.monochrome
        || options.scale.is_some_and(|s| s < 1.0)
        || options.max_width.is_some()
        || options.max_height.is_some()
    {
        recompress_images(&mut doc, options);
    }

    strip_extras(&mut doc, options.strip_metadata);
    doc.prune_objects();
    deduplicate_streams(&mut doc);
    recompress_streams(&mut doc);
    optimize_jpegs(&mut doc, options.strip_metadata);

    Ok(Compressed {
        data: save_smallest(&mut doc, page_count)?,
        notes,
        target_met: true,
    })
}

/// Saves with object streams and with a classic table, and keeps the smallest
/// result that loads back with every page.
fn save_smallest(doc: &mut Document, page_count: usize) -> Result<Vec<u8>> {
    let loads =
        |bytes: &[u8]| Document::load_mem(bytes).is_ok_and(|d| d.get_pages().len() == page_count);

    let mut classic = Vec::new();
    doc.clone()
        .save_to(&mut classic)
        .map_err(|e| MorphError::PdfError(format!("Failed to save PDF: {}", e)))?;

    let mut modern = Vec::new();
    let settings = SaveOptions::builder()
        .use_object_streams(true)
        .use_xref_streams(true)
        .compression_level(9)
        .build();
    let saved = doc.save_with_options(&mut modern, settings).is_ok();

    if saved && modern.len() < classic.len() && loads(&modern) {
        Ok(modern)
    } else if loads(&classic) {
        Ok(classic)
    } else {
        Err(MorphError::ValidationFailed(
            "The compressed PDF failed verification".into(),
        ))
    }
}

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(object),
        other => other,
    }
}

fn lookup<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    dict.get(key).ok().map(|o| resolve(doc, o))
}

fn integer(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
    lookup(doc, dict, key)?.as_i64().ok()
}

fn number(object: &Object) -> Option<f64> {
    match object {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(f64::from(*r)),
        _ => None,
    }
}

fn is_name(object: Option<&Object>, name: &[u8]) -> bool {
    object.is_some_and(|o| o.as_name().is_ok_and(|n| n == name))
}

// ---------------------------------------------------------------------------
// Where is each image displayed, and how large?
// ---------------------------------------------------------------------------

type Matrix = [f64; 6];

fn multiply(m: Matrix, n: Matrix) -> Matrix {
    [
        m[0] * n[0] + m[1] * n[2],
        m[0] * n[1] + m[1] * n[3],
        m[2] * n[0] + m[3] * n[2],
        m[2] * n[1] + m[3] * n[3],
        m[4] * n[0] + m[5] * n[2] + n[4],
        m[4] * n[1] + m[5] * n[3] + n[5],
    ]
}

fn matrix_from(values: &[Object]) -> Option<Matrix> {
    let numbers: Vec<f64> = values.iter().filter_map(number).collect();
    <Matrix>::try_from(numbers).ok()
}

/// Largest size, in points, at which each image is drawn on any page.
fn image_placements(doc: &Document) -> HashMap<ObjectId, (f64, f64)> {
    let mut placements = HashMap::new();
    for page_id in doc.get_pages().into_values() {
        let Ok(content) = doc.get_page_content(page_id) else {
            continue;
        };
        // Resources may be inherited from any ancestor in the page tree.
        let mut node = doc.get_dictionary(page_id).ok();
        let mut resources = None;
        for _ in 0..32 {
            let Some(dict) = node else { break };
            resources = lookup(doc, dict, b"Resources").and_then(|o| o.as_dict().ok());
            if resources.is_some() {
                break;
            }
            node = lookup(doc, dict, b"Parent").and_then(|o| o.as_dict().ok());
        }
        if let Some(resources) = resources {
            walk_content(
                doc,
                &content,
                resources,
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                0,
                &mut placements,
            );
        }
    }
    placements
}

fn walk_content(
    doc: &Document,
    content: &[u8],
    resources: &Dictionary,
    mut ctm: Matrix,
    depth: u8,
    placements: &mut HashMap<ObjectId, (f64, f64)>,
) {
    let Ok(content) = Content::decode(content) else {
        return;
    };
    let xobjects = lookup(doc, resources, b"XObject").and_then(|o| o.as_dict().ok());
    let mut stack = Vec::new();

    for operation in content.operations {
        match operation.operator.as_str() {
            "q" => stack.push(ctm),
            "Q" => ctm = stack.pop().unwrap_or(ctm),
            "cm" => {
                if let Some(m) = matrix_from(&operation.operands) {
                    ctm = multiply(m, ctm);
                }
            }
            "Do" => {
                let Some(id) = operation
                    .operands
                    .first()
                    .and_then(|o| o.as_name().ok())
                    .and_then(|name| xobjects?.get(name).ok())
                    .and_then(|o| o.as_reference().ok())
                else {
                    continue;
                };
                let Ok(Object::Stream(stream)) = doc.get_object(id) else {
                    continue;
                };
                if is_name(stream.dict.get(b"Subtype").ok(), b"Image") {
                    let size = placements.entry(id).or_insert((0.0, 0.0));
                    size.0 = size.0.max(ctm[0].hypot(ctm[1]));
                    size.1 = size.1.max(ctm[2].hypot(ctm[3]));
                } else if depth < 8 && is_name(stream.dict.get(b"Subtype").ok(), b"Form") {
                    let matrix = lookup(doc, &stream.dict, b"Matrix")
                        .and_then(|o| o.as_array().ok())
                        .and_then(|a| matrix_from(a));
                    let inner_ctm = matrix.map_or(ctm, |m| multiply(m, ctm));
                    let inner_resources = lookup(doc, &stream.dict, b"Resources")
                        .and_then(|o| o.as_dict().ok())
                        .unwrap_or(resources);
                    let bytes = stream
                        .decompressed_content()
                        .unwrap_or_else(|_| stream.content.clone());
                    walk_content(
                        doc,
                        &bytes,
                        inner_resources,
                        inner_ctm,
                        depth + 1,
                        placements,
                    );
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Image re-encoding
// ---------------------------------------------------------------------------

fn filter_names(doc: &Document, dict: &Dictionary) -> Vec<Vec<u8>> {
    match lookup(doc, dict, b"Filter") {
        Some(Object::Name(name)) => vec![name.clone()],
        Some(Object::Array(items)) => items
            .iter()
            .filter_map(|o| resolve(doc, o).as_name().ok().map(<[u8]>::to_vec))
            .collect(),
        _ => Vec::new(),
    }
}

/// Number of colour components, for the colour spaces that survive a JPEG
/// round trip. Indexed, CMYK and spot colours return `None` and are left alone.
fn components(doc: &Document, dict: &Dictionary) -> Option<u8> {
    match lookup(doc, dict, b"ColorSpace")? {
        Object::Name(name) if name == b"DeviceRGB" => Some(3),
        Object::Name(name) if name == b"DeviceGray" => Some(1),
        Object::Array(items) if is_name(items.first(), b"ICCBased") => {
            let profile = resolve(doc, items.get(1)?).as_stream().ok()?;
            match integer(doc, &profile.dict, b"N")? {
                3 => Some(3),
                1 => Some(1),
                _ => None,
            }
        }
        _ => None,
    }
}

fn inflate(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, limit).ok()
}

/// Reverses the TIFF (2) or PNG (10-15) predictor of an 8-bit image.
fn unpredict(data: Vec<u8>, predictor: i64, row: usize, bpp: usize) -> Option<Vec<u8>> {
    match predictor {
        1 => Some(data),
        2 => {
            let mut data = data;
            for line in data.chunks_mut(row) {
                for i in bpp..line.len() {
                    line[i] = line[i].wrapping_add(line[i - bpp]);
                }
            }
            Some(data)
        }
        10..=15 => {
            let mut out: Vec<u8> = Vec::with_capacity(data.len());
            for line in data.chunks_exact(row + 1) {
                let start = out.len();
                for i in 0..row {
                    let left = if i >= bpp { out[start + i - bpp] } else { 0 };
                    let up = if start >= row {
                        out[start + i - row]
                    } else {
                        0
                    };
                    let corner = if start >= row && i >= bpp {
                        out[start + i - row - bpp]
                    } else {
                        0
                    };
                    let prediction = match line[0] {
                        0 => 0,
                        1 => left,
                        2 => up,
                        3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                        4 => paeth(left, up, corner),
                        _ => return None,
                    };
                    out.push(line[i + 1].wrapping_add(prediction));
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn decode_image(doc: &Document, stream: &Stream) -> Option<DynamicImage> {
    let dict = &stream.dict;
    let width = u32::try_from(integer(doc, dict, b"Width")?).ok()?;
    let height = u32::try_from(integer(doc, dict, b"Height")?).ok()?;
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return None;
    }
    // Stencil masks, colour-key masks and custom decode arrays depend on exact
    // sample values, which lossy re-encoding would break.
    if integer(doc, dict, b"BitsPerComponent")? != 8
        || dict.has(b"ImageMask")
        || dict.has(b"Decode")
        || matches!(lookup(doc, dict, b"Mask"), Some(Object::Array(_)))
    {
        return None;
    }
    let channels = components(doc, dict)?;
    let filters = filter_names(doc, dict);
    let filters: Vec<&[u8]> = filters.iter().map(Vec::as_slice).collect();

    let decode_jpeg = |bytes: &[u8]| {
        let image = ::image::load_from_memory_with_format(bytes, ImageFormat::Jpeg).ok()?;
        let matches = image.color().channel_count() == channels
            && image.width() == width
            && image.height() == height;
        matches.then_some(image)
    };
    let limit = (width as usize * channels as usize + 1) * height as usize;

    match filters.as_slice() {
        [b"DCTDecode"] if !dict.has(b"DecodeParms") => decode_jpeg(&stream.content),
        [b"FlateDecode", b"DCTDecode"] if !dict.has(b"DecodeParms") => {
            decode_jpeg(&inflate(&stream.content, MAX_STREAM_BYTES)?)
        }
        [] | [b"FlateDecode"] => {
            let row = width as usize * channels as usize;
            let mut samples = if filters.is_empty() {
                stream.content.clone()
            } else {
                let raw = inflate(&stream.content, limit)?;
                let predictor = match lookup(doc, dict, b"DecodeParms") {
                    Some(Object::Dictionary(parms)) => {
                        integer(doc, parms, b"Predictor").unwrap_or(1)
                    }
                    Some(Object::Null) | None => 1,
                    Some(_) => return None,
                };
                unpredict(raw, predictor, row, channels as usize)?
            };
            let expected = row * height as usize;
            if samples.len() < expected {
                return None;
            }
            samples.truncate(expected);
            if channels == 1 {
                GrayImage::from_raw(width, height, samples).map(DynamicImage::ImageLuma8)
            } else {
                RgbImage::from_raw(width, height, samples).map(DynamicImage::ImageRgb8)
            }
        }
        _ => None,
    }
}

/// Otsu's method: the grey level that best separates ink from paper.
pub(super) fn otsu_threshold(image: &GrayImage) -> u8 {
    let mut histogram = [0u64; 256];
    for pixel in image.pixels() {
        histogram[pixel[0] as usize] += 1;
    }
    let total: u64 = histogram.iter().sum();
    let sum: f64 = histogram
        .iter()
        .enumerate()
        .map(|(i, &n)| i as f64 * n as f64)
        .sum();
    let (mut weight, mut partial, mut best, mut threshold) = (0u64, 0.0, -1.0, 127u8);
    for (level, &count) in histogram.iter().enumerate() {
        weight += count;
        partial += level as f64 * count as f64;
        if weight == 0 || weight == total {
            continue;
        }
        let rest = total - weight;
        let difference = partial / weight as f64 - (sum - partial) / rest as f64;
        let variance = weight as f64 * rest as f64 * difference * difference;
        if variance > best {
            best = variance;
            threshold = level as u8;
        }
    }
    threshold
}

/// CCITT Group 4, the fax encoding PDF readers use for 1-bit scans.
fn encode_group4(image: &GrayImage) -> Option<Vec<u8>> {
    let width = u16::try_from(image.width()).ok()?;
    let threshold = otsu_threshold(image);
    let mut encoder = fax::encoder::Encoder::new(fax::VecWriter::new());
    for line in image.as_raw().chunks_exact(width as usize) {
        let pixels = line.iter().map(|&v| {
            if v <= threshold {
                fax::Color::Black
            } else {
                fax::Color::White
            }
        });
        encoder.encode_line(pixels, width).ok()?;
    }
    Some(encoder.finish().ok()?.finish())
}

struct Replacement {
    content: Vec<u8>,
    width: u32,
    height: u32,
    bits: i64,
    filter: &'static str,
    /// `None` keeps the original colour space, including any ICC profile.
    color_space: Option<&'static str>,
}

fn reencode(
    doc: &Document,
    stream: &Stream,
    placement: Option<&(f64, f64)>,
    options: &CompressOptions,
) -> Option<Replacement> {
    let width = integer(doc, &stream.dict, b"Width")?;
    let height = integer(doc, &stream.dict, b"Height")?;
    // Icons and rules gain nothing and visibly suffer.
    if width < 32 || height < 32 {
        return None;
    }
    // A matte colour ties the soft mask to the image's exact dimensions.
    if let Some(Object::Stream(mask)) = lookup(doc, &stream.dict, b"SMask") {
        if mask.dict.has(b"Matte") {
            return None;
        }
    }

    let (width, height) = (width as u32, height as u32);
    let mut factor = options.resize_factor(width, height);
    if let (Some(dpi), Some(&(points_w, points_h))) = (options.dpi, placement) {
        if points_w > 0.0 && points_h > 0.0 {
            let needed_w = points_w / 72.0 * f64::from(dpi) / f64::from(width);
            let needed_h = points_h / 72.0 * f64::from(dpi) / f64::from(height);
            let needed = needed_w.max(needed_h);
            // Resampling by less than 10% costs sharpness for almost no saving.
            if needed < 0.9 {
                factor = factor.min(needed);
            }
        }
    }

    let transforms = options.grayscale || options.monochrome;
    if factor >= 1.0 && options.quality.is_none() && !transforms {
        return None;
    }

    let mut image = decode_image(doc, stream)?;
    let was_colour = image.color().channel_count() == 3;
    if factor < 1.0 {
        let scaled = |side: u32| ((f64::from(side) * factor).round() as u32).max(1);
        image = image.resize_exact(scaled(width), scaled(height), FilterType::Lanczos3);
    }
    if transforms {
        image = DynamicImage::ImageLuma8(image.to_luma8());
    }

    let old_len = stream.content.len();
    let (new_width, new_height) = (image.width(), image.height());

    if options.monochrome {
        let content = encode_group4(image.as_luma8()?)?;
        return (content.len() < old_len).then_some(Replacement {
            content,
            width: new_width,
            height: new_height,
            bits: 1,
            filter: "CCITTFaxDecode",
            color_space: Some("DeviceGray"),
        });
    }

    let mut content = Vec::new();
    image
        .write_with_encoder(::image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut content,
            options.quality.unwrap_or(90),
        ))
        .ok()?;

    let converted = options.grayscale && was_colour;
    // Require a real saving before trading a generation of quality for it.
    if !converted && content.len() as f64 >= old_len as f64 * 0.95 {
        return None;
    }
    Some(Replacement {
        content,
        width: new_width,
        height: new_height,
        bits: 8,
        filter: "DCTDecode",
        color_space: converted.then_some("DeviceGray"),
    })
}

fn recompress_images(doc: &mut Document, options: &CompressOptions) {
    let placements = image_placements(doc);

    // Soft masks and stencils are images too, but must stay lossless.
    let masks: HashSet<ObjectId> = doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .flat_map(|s| [s.dict.get(b"SMask"), s.dict.get(b"Mask")])
        .filter_map(|entry| entry.ok()?.as_reference().ok())
        .collect();

    let replacements: Vec<(ObjectId, Replacement)> = doc
        .objects
        .iter()
        .filter(|(id, _)| !masks.contains(id))
        .filter_map(|(&id, object)| {
            let stream = object.as_stream().ok()?;
            if !is_name(stream.dict.get(b"Subtype").ok(), b"Image") {
                return None;
            }
            reencode(doc, stream, placements.get(&id), options).map(|r| (id, r))
        })
        .collect();

    for (id, replacement) in replacements {
        let Some(Object::Stream(stream)) = doc.objects.get_mut(&id) else {
            continue;
        };
        stream.dict.remove(b"DecodeParms");
        stream.dict.set("Width", i64::from(replacement.width));
        stream.dict.set("Height", i64::from(replacement.height));
        stream.dict.set("BitsPerComponent", replacement.bits);
        stream.dict.set(
            "Filter",
            Object::Name(replacement.filter.as_bytes().to_vec()),
        );
        if let Some(space) = replacement.color_space {
            stream
                .dict
                .set("ColorSpace", Object::Name(space.as_bytes().to_vec()));
        }
        if replacement.bits == 1 {
            let mut parms = Dictionary::new();
            parms.set("K", -1_i64);
            parms.set("Columns", i64::from(replacement.width));
            parms.set("Rows", i64::from(replacement.height));
            stream.dict.set("DecodeParms", Object::Dictionary(parms));
        }
        stream.set_content(replacement.content);
        stream.allows_compression = false;
    }
}

// ---------------------------------------------------------------------------
// Structure
// ---------------------------------------------------------------------------

/// Removes page thumbnails and, when requested, identifying metadata. The
/// objects they pointed to are collected by the following prune.
fn strip_extras(doc: &mut Document, metadata: bool) {
    fn clean(dict: &mut Dictionary, metadata: bool) {
        dict.remove(b"Thumb");
        if metadata {
            dict.remove(b"Metadata");
            dict.remove(b"PieceInfo");
        }
    }
    for object in doc.objects.values_mut() {
        match object {
            Object::Dictionary(dict) => clean(dict, metadata),
            Object::Stream(stream) => clean(&mut stream.dict, metadata),
            _ => {}
        }
    }
    if metadata {
        doc.trailer.remove(b"Info");
    }
}

fn remap(object: &mut Object, map: &BTreeMap<ObjectId, ObjectId>) {
    match object {
        Object::Reference(id) => {
            if let Some(&to) = map.get(id) {
                *id = to;
            }
        }
        Object::Array(items) => items.iter_mut().for_each(|o| remap(o, map)),
        Object::Dictionary(dict) => dict.iter_mut().for_each(|(_, o)| remap(o, map)),
        Object::Stream(stream) => stream.dict.iter_mut().for_each(|(_, o)| remap(o, map)),
        _ => {}
    }
}

/// Points every reference to a byte-identical stream at a single copy. Merged
/// documents often carry the same logo or font many times.
fn deduplicate_streams(doc: &mut Document) {
    // Repeated because merging masks or fonts can make their parents identical.
    for _ in 0..3 {
        let mut seen: HashMap<(String, &[u8]), ObjectId> = HashMap::new();
        let mut duplicates = BTreeMap::new();
        for (&id, object) in &doc.objects {
            let Object::Stream(stream) = object else {
                continue;
            };
            let mut entries: Vec<String> = stream
                .dict
                .iter()
                .filter(|(key, _)| key.as_slice() != b"Length")
                .map(|(key, value)| format!("{:?}={:?}", key, value))
                .collect();
            entries.sort();
            let key = (entries.join(";"), stream.content.as_slice());
            match seen.get(&key) {
                Some(&first) => {
                    duplicates.insert(id, first);
                }
                None => {
                    seen.insert(key, id);
                }
            }
        }
        if duplicates.is_empty() {
            return;
        }
        for id in duplicates.keys() {
            doc.objects.remove(id);
        }
        for object in doc.objects.values_mut() {
            remap(object, &duplicates);
        }
        for (_, value) in doc.trailer.iter_mut() {
            remap(value, &duplicates);
        }
    }
}

/// Re-deflates Flate and unfiltered streams at maximum effort. Any predictor
/// parameters stay valid because only the deflate layer changes.
fn recompress_streams(doc: &mut Document) {
    for object in doc.objects.values_mut() {
        let Object::Stream(stream) = object else {
            continue;
        };
        // XMP metadata stays uncompressed so external tools can read it.
        if is_name(stream.dict.get(b"Type").ok(), b"Metadata") {
            continue;
        }
        let raw = match stream.dict.get(b"Filter") {
            Err(_) => stream.content.clone(),
            Ok(filter) => {
                let flate = match filter {
                    Object::Name(name) => name == b"FlateDecode",
                    Object::Array(items) => {
                        items.len() == 1 && is_name(items.first(), b"FlateDecode")
                    }
                    _ => false,
                };
                if !flate {
                    continue;
                }
                match inflate(&stream.content, MAX_STREAM_BYTES) {
                    Some(raw) => raw,
                    None => continue,
                }
            }
        };
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 9);
        if packed.len() < stream.content.len() {
            stream
                .dict
                .set("Filter", Object::Name(b"FlateDecode".to_vec()));
            stream.set_content(packed);
        }
    }
}

/// Losslessly re-packs embedded JPEGs, and removes the camera and location data
/// they carry when metadata is being stripped.
fn optimize_jpegs(doc: &mut Document, strip_metadata: bool) {
    for object in doc.objects.values_mut() {
        let Object::Stream(stream) = object else {
            continue;
        };
        if !is_name(stream.dict.get(b"Filter").ok(), b"DCTDecode") {
            continue;
        }
        let mut best = jpegtran::optimize(&stream.content)
            .filter(|smaller| smaller.len() < stream.content.len());
        if strip_metadata {
            best = strip_jpeg(best.as_deref().unwrap_or(&stream.content)).or(best);
        }
        if let Some(content) = best {
            stream.set_content(content);
        }
    }
}
