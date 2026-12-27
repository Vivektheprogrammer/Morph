use super::*;
use ::image::{ImageFormat, Rgb, RgbImage};
use lopdf::{content::Content, content::Operation, dictionary, Document, Object, Stream};
use std::io::Cursor;

/// Detailed but compressible content, so quality and size settings matter.
fn photo(width: u32, height: u32) -> RgbImage {
    RgbImage::from_fn(width, height, |x, y| {
        let noise = (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)) % 23;
        Rgb([
            (x * 255 / width) as u8,
            (y * 255 / height) as u8,
            (noise * 11) as u8,
        ])
    })
}

fn encoded(format: ImageFormat) -> Vec<u8> {
    let mut data = Vec::new();
    photo(600, 400)
        .write_to(&mut Cursor::new(&mut data), format)
        .unwrap();
    data
}

/// A two-page PDF drawing the same 1200x800 raw image, stored twice, at
/// 288x192 points (300 DPI), with metadata attached.
fn scan_pdf() -> Vec<u8> {
    let mut doc = Document::with_version("1.4");
    let pages_id = doc.new_object_id();
    let raw = photo(1200, 800).into_raw();
    let kids: Vec<Object> = (0..2)
        .map(|_| {
            let image = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image",
                    "Width" => 1200, "Height" => 800,
                    "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
                },
                raw.clone(),
            ));
            let content = Content {
                operations: vec![
                    Operation::new("q", vec![]),
                    Operation::new("cm", [288, 0, 0, 192, 10, 10].map(Object::from).to_vec()),
                    Operation::new("Do", vec!["Im0".into()]),
                    Operation::new("Q", vec![]),
                ],
            };
            let content = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => content,
                "MediaBox" => [0, 0, 612, 792].map(Object::from).to_vec(),
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
            })
            .into()
        })
        .collect();
    doc.objects.insert(
        pages_id,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }.into(),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    let info = doc.add_object(dictionary! { "Author" => Object::string_literal("Secret Author") });
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    let mut data = Vec::new();
    doc.save_to(&mut data).unwrap();
    data
}

fn images(data: &[u8]) -> Vec<Stream> {
    Document::load_mem(data)
        .unwrap()
        .objects
        .into_values()
        .filter_map(|o| match o {
            Object::Stream(s)
                if s.dict
                    .get(b"Subtype")
                    .is_ok_and(|v| v.as_name().is_ok_and(|n| n == b"Image")) =>
            {
                Some(s)
            }
            _ => None,
        })
        .collect()
}

fn int(stream: &Stream, key: &[u8]) -> i64 {
    stream.dict.get(key).unwrap().as_i64().unwrap()
}

fn run(data: &[u8], options: &CompressOptions) -> Compressed {
    CompressEngine::compress_bytes(data, options).unwrap()
}

#[test]
fn lossless_pdf_keeps_pixels_and_metadata_and_shares_duplicates() {
    let source = scan_pdf();
    let result = run(&source, &CompressOptions::default());
    assert!(result.data.len() < source.len() / 2);

    let images = images(&result.data);
    assert_eq!(images.len(), 1, "identical images should be stored once");
    let pixels = miniz_oxide::inflate::decompress_to_vec_zlib(&images[0].content).unwrap();
    assert_eq!(pixels, photo(1200, 800).into_raw());

    let doc = Document::load_mem(&result.data).unwrap();
    assert_eq!(doc.get_pages().len(), 2);
    assert!(doc.trailer.get(b"Info").is_ok());
}

#[test]
fn email_preset_downsamples_to_150_dpi_as_jpeg() {
    let source = scan_pdf();
    let result = run(&source, &CompressOptions::from_preset(Preset::Email));
    assert!(result.data.len() < source.len() / 10);
    let image = &images(&result.data)[0];
    assert_eq!((int(image, b"Width"), int(image, b"Height")), (600, 400));
    assert_eq!(
        image.dict.get(b"Filter").unwrap().as_name().unwrap(),
        b"DCTDecode"
    );
}

#[test]
fn strip_metadata_removes_document_info() {
    let options = CompressOptions {
        strip_metadata: true,
        ..Default::default()
    };
    let result = run(&scan_pdf(), &options);
    let doc = Document::load_mem(&result.data).unwrap();
    assert!(doc.trailer.get(b"Info").is_err());
    assert!(!result.data.windows(13).any(|w| w == b"Secret Author"));
}

#[test]
fn monochrome_produces_decodable_group4() {
    let options = CompressOptions {
        monochrome: true,
        ..Default::default()
    };
    let result = run(&scan_pdf(), &options);
    let image = &images(&result.data)[0];
    assert_eq!(int(image, b"BitsPerComponent"), 1);

    let mut lines = 0;
    fax::decoder::decode_g4(image.content.iter().copied(), 1200, Some(800), |_| {
        lines += 1
    })
    .expect("group 4 data should decode");
    assert_eq!(lines, 800);
}

#[test]
fn target_size_is_met_strictly_or_reported() {
    let source = scan_pdf();
    let options = CompressOptions {
        target_size: Some(60 * 1024),
        ..Default::default()
    };
    let result = run(&source, &options);
    assert!(result.target_met);
    assert!(result.data.len() < 60 * 1024);

    let impossible = CompressOptions {
        target_size: Some(100),
        ..Default::default()
    };
    assert!(!run(&source, &impossible).target_met);
}

#[test]
fn image_formats_shrink_and_stay_decodable() {
    for format in [ImageFormat::Jpeg, ImageFormat::Png, ImageFormat::WebP] {
        let source = encoded(format);
        let mut options = CompressOptions::from_preset(Preset::Web);
        options.max_width = Some(300);
        let result = run(&source, &options);
        assert!(result.data.len() < source.len(), "{:?}", format);
        let image = ::image::load_from_memory(&result.data).unwrap();
        assert_eq!((image.width(), image.height()), (300, 200), "{:?}", format);
    }
}

#[test]
fn lossless_png_keeps_every_pixel() {
    let source = encoded(ImageFormat::Png);
    let result = run(&source, &CompressOptions::default());
    assert!(result.data.len() <= source.len());
    let image = ::image::load_from_memory(&result.data).unwrap();
    assert_eq!(image.to_rgb8(), photo(600, 400));
}

#[test]
fn compress_file_names_output_and_never_touches_source() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("scan.v2.pdf");
    let source = scan_pdf();
    std::fs::write(&input, &source).unwrap();

    let options = CompressOptions::from_preset(Preset::Web);
    let first = CompressEngine::compress_file(&input, &options, &Default::default()).unwrap();
    let second = CompressEngine::compress_file(&input, &options, &Default::default()).unwrap();
    assert!(first.output.unwrap().ends_with("scan.v2_compressed.pdf"));
    assert!(second
        .output
        .unwrap()
        .ends_with("scan.v2_compressed (1).pdf"));
    assert_eq!(std::fs::read(&input).unwrap(), source);
}

#[test]
fn compress_file_writes_nothing_when_there_is_no_gain() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("photo.jpg");
    // Already optimized, so a second pass has nothing left to do.
    let optimized = run(&encoded(ImageFormat::Jpeg), &CompressOptions::default()).data;
    std::fs::write(&input, optimized).unwrap();

    let report =
        CompressEngine::compress_file(&input, &CompressOptions::default(), &Default::default())
            .unwrap();
    assert!(report.output.is_none());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn lossless_jpeg_shrinks_without_changing_pixels() {
    let source = encoded(ImageFormat::Jpeg);
    let result = run(&source, &CompressOptions::default());
    assert!(result.data.len() < source.len());
    let decode = |data: &[u8]| ::image::load_from_memory(data).unwrap().to_rgb8();
    assert_eq!(decode(&result.data), decode(&source));
}

#[test]
fn lossless_jpeg_keeps_damaged_or_extended_files_as_they_are() {
    let mut extended = encoded(ImageFormat::Jpeg);
    extended.extend_from_slice(b"motion photo video");
    assert_eq!(run(&extended, &CompressOptions::default()).data, extended);

    let truncated = encoded(ImageFormat::Jpeg)[..2000].to_vec();
    assert_eq!(run(&truncated, &CompressOptions::default()).data, truncated);
}

#[test]
fn parses_sizes() {
    assert_eq!(parse_size("2MB"), Some(2 * 1024 * 1024));
    assert_eq!(parse_size("500 kb"), Some(500 * 1024));
    assert_eq!(parse_size("1.5m"), Some(1_572_864));
    assert_eq!(parse_size("2XB"), None);
    assert_eq!(parse_size("0"), None);
}
