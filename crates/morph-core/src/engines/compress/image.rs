//! JPEG, PNG and WebP compression.

use super::{jpegtran, pdf::otsu_threshold, CompressOptions, Compressed};
use crate::error::{MorphError, Result};
use ::image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use ::image::codecs::png::{PngDecoder, PngEncoder};
use ::image::codecs::webp::WebPDecoder;
use ::image::imageops::FilterType;
use ::image::metadata::Orientation;
use ::image::{ColorType, DynamicImage, ImageDecoder, ImageEncoder, Limits};
use std::io::Cursor;

fn image_error(e: impl std::fmt::Display) -> MorphError {
    MorphError::ImageError(e.to_string())
}

struct Decoded {
    image: DynamicImage,
    icc: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
}

/// Decodes with size limits and applies the EXIF orientation, which would
/// otherwise be lost and leave photos sideways.
fn decode(mut decoder: impl ImageDecoder) -> Result<Decoded> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    decoder.set_limits(limits).map_err(image_error)?;

    let icc = decoder.icc_profile().ok().flatten();
    let mut exif = decoder.exif_metadata().ok().flatten();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    if let Some(chunk) = exif.as_mut() {
        let _ = Orientation::remove_from_exif_chunk(chunk);
    }
    let mut image = DynamicImage::from_decoder(decoder).map_err(image_error)?;
    image.apply_orientation(orientation);
    Ok(Decoded { image, icc, exif })
}

fn transform(mut image: DynamicImage, options: &CompressOptions) -> DynamicImage {
    let factor = options.resize_factor(image.width(), image.height());
    if factor < 1.0 {
        let scaled = |side: u32| ((f64::from(side) * factor).round() as u32).max(1);
        image = image.resize_exact(
            scaled(image.width()),
            scaled(image.height()),
            FilterType::Lanczos3,
        );
    }
    if options.grayscale || options.monochrome {
        image = if image.color().has_alpha() {
            DynamicImage::ImageLumaA8(image.to_luma_alpha8())
        } else {
            DynamicImage::ImageLuma8(image.to_luma8())
        };
    }
    image
}

fn needs_pixels(options: &CompressOptions) -> bool {
    options.grayscale
        || options.monochrome
        || options.scale.is_some_and(|s| s < 1.0)
        || options.max_width.is_some()
        || options.max_height.is_some()
}

fn done(data: Vec<u8>) -> Result<Compressed> {
    Ok(Compressed {
        data,
        notes: Vec::new(),
        target_met: true,
    })
}

/// Drops EXIF, XMP, IPTC and comments without touching the image data. Colour
/// information is kept, and so is the orientation.
pub(super) fn strip_jpeg(data: &[u8]) -> Option<Vec<u8>> {
    let orientation = JpegDecoder::new(Cursor::new(data))
        .ok()?
        .orientation()
        .ok()?
        .to_exif();
    let mut out = vec![0xFF, 0xD8];
    if orientation > 1 {
        // A minimal EXIF block holding only the orientation tag.
        out.extend_from_slice(&[
            0xFF,
            0xE1,
            0x00,
            0x22,
            b'E',
            b'x',
            b'i',
            b'f',
            0,
            0,
            b'M',
            b'M',
            0,
            42,
            0,
            0,
            0,
            8,
            0,
            1,
            0x01,
            0x12,
            0,
            3,
            0,
            0,
            0,
            1,
            0,
            orientation,
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
    }
    let mut i = 2;
    while i + 4 <= data.len() && data[i] == 0xFF {
        let marker = data[i + 1];
        if marker == 0xDA {
            out.extend_from_slice(&data[i..]);
            return Some(out);
        }
        let length = usize::from(u16::from_be_bytes([data[i + 2], data[i + 3]]));
        let end = i + 2 + length;
        if length < 2 || end > data.len() {
            return None;
        }
        // APP0 (JFIF), APP2 (ICC) and APP14 (Adobe colour transform) affect display.
        let metadata =
            marker == 0xFE || (0xE1..=0xEF).contains(&marker) && marker != 0xE2 && marker != 0xEE;
        if !metadata {
            out.extend_from_slice(&data[i..end]);
        }
        i = end;
    }
    None
}

/// Shrinks a JPEG without changing any pixel, then drops metadata if asked.
fn lossless_jpeg(data: &[u8], options: &CompressOptions) -> Result<Vec<u8>> {
    let optimized = jpegtran::optimize(data)
        .filter(|smaller| smaller.len() < data.len())
        .unwrap_or_else(|| data.to_vec());
    match options.strip_metadata {
        true => strip_jpeg(&optimized).ok_or_else(|| image_error("Malformed JPEG")),
        false => Ok(optimized),
    }
}

pub(super) fn compress_jpeg(data: &[u8], options: &CompressOptions) -> Result<Compressed> {
    if options.monochrome {
        return Err(MorphError::UnsupportedFormat(
            "--monochrome applies to PDF and PNG files, not JPEG".into(),
        ));
    }
    if options.quality.is_none() && !needs_pixels(options) {
        // Re-encoding a JPEG is always lossy, so only its packing is rebuilt.
        return done(lossless_jpeg(data, options)?);
    }

    let decoder = JpegDecoder::new(Cursor::new(data)).map_err(image_error)?;
    // A CMYK profile would be wrong for the RGB pixels the decoder returns.
    let source_channels = decoder.original_color_type().channel_count();
    let decoded = decode(decoder)?;
    let keeps_profile = source_channels < 4 && !options.grayscale;
    let image = transform(decoded.image, options);
    let image = match image.color() {
        ColorType::L8 | ColorType::Rgb8 => image,
        _ => DynamicImage::ImageRgb8(image.to_rgb8()),
    };

    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, options.quality.unwrap_or(90));
    if let Some(icc) = decoded.icc.filter(|_| keeps_profile) {
        let _ = encoder.set_icc_profile(icc);
    }
    if let Some(exif) = decoded.exif.filter(|_| !options.strip_metadata) {
        let _ = encoder.set_exif_metadata(exif);
    }
    image.write_with_encoder(encoder).map_err(image_error)?;

    // Recompressing an already small JPEG can grow it; keep the original then.
    if out.len() >= data.len() && !needs_pixels(options) {
        return done(lossless_jpeg(data, options)?);
    }
    done(out)
}

pub(super) fn compress_png(data: &[u8], options: &CompressOptions) -> Result<Compressed> {
    let mut working = data.to_vec();

    if needs_pixels(options) {
        let decoder = PngDecoder::new(Cursor::new(data)).map_err(image_error)?;
        if decoder.is_apng().map_err(image_error)? {
            return Err(MorphError::UnsupportedFormat(
                "Animated PNGs cannot be resized or recoloured".into(),
            ));
        }
        let decoded = decode(decoder)?;
        let mut image = transform(decoded.image, options);
        if options.monochrome {
            let mut gray = image.to_luma8();
            let threshold = otsu_threshold(&gray);
            for pixel in gray.pixels_mut() {
                pixel[0] = if pixel[0] <= threshold { 0 } else { 255 };
            }
            image = DynamicImage::ImageLuma8(gray);
        }
        working.clear();
        let mut encoder = PngEncoder::new(&mut working);
        if let Some(icc) = decoded
            .icc
            .filter(|_| !options.grayscale && !options.monochrome)
        {
            let _ = encoder.set_icc_profile(icc);
        }
        image.write_with_encoder(encoder).map_err(image_error)?;
    }

    let mut settings = oxipng::Options::from_preset(if options.quality.is_some() { 4 } else { 2 });
    settings.strip = if options.strip_metadata {
        oxipng::StripChunks::Safe
    } else {
        oxipng::StripChunks::None
    };
    done(oxipng::optimize_from_memory(&working, &settings).map_err(image_error)?)
}

pub(super) fn compress_webp(data: &[u8], options: &CompressOptions) -> Result<Compressed> {
    let decoder = WebPDecoder::new(Cursor::new(data)).map_err(image_error)?;
    if decoder.has_animation() {
        return Err(MorphError::UnsupportedFormat(
            "Animated WebP files cannot be compressed".into(),
        ));
    }
    let lossless_source = data.windows(4).take(64).any(|w| w == b"VP8L");
    // Re-encoding a lossy WebP losslessly only makes it bigger.
    if options.quality.is_none()
        && !needs_pixels(options)
        && !options.strip_metadata
        && !lossless_source
    {
        return done(data.to_vec());
    }

    let image = transform(decode(decoder)?.image, options);
    let (width, height) = (image.width(), image.height());
    let has_alpha = image.color().has_alpha();
    let pixels = if has_alpha {
        image.to_rgba8().into_raw()
    } else {
        image.to_rgb8().into_raw()
    };
    let encoder = if has_alpha {
        webp::Encoder::from_rgba(&pixels, width, height)
    } else {
        webp::Encoder::from_rgb(&pixels, width, height)
    };
    let memory = match options.quality {
        Some(quality) => encoder.encode(f32::from(quality)),
        None => encoder.encode_lossless(),
    };
    if memory.is_empty() {
        return Err(image_error("WebP encoding failed"));
    }
    if memory.len() >= data.len() && !needs_pixels(options) && !options.strip_metadata {
        return done(data.to_vec());
    }
    done(memory.to_vec())
}
