// SPDX-License-Identifier: AGPL-3.0-or-later
//! Builders for the PDFs the tests in this and the CLI crate redact.

use image::{DynamicImage, Rgba, RgbaImage};
use mupdf::pdf::{PdfDocument, PdfWriteOptions};
use pdfium_render::prelude::*;
use pumapdf_core::Document;

/// The secret that the generated documents contain.
pub const SECRET: &str = "123-45-6789";

/// Letter-size pages with Helvetica 14 pt lines at x = 72. Each line is
/// `(text, baseline y)`; a page is a slice of lines.
pub fn text_pdf(pages: &[&[(&str, f32)]]) -> Vec<u8> {
    let mut doc = Document::new_empty().expect("PDFium");
    let font = doc.pdf_mut().fonts_mut().helvetica();
    for lines in pages {
        let mut page = doc
            .pdf_mut()
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::from_points(
                PdfPoints::new(612.0),
                PdfPoints::new(792.0),
            ))
            .expect("page");
        for (text, y) in *lines {
            page.objects_mut()
                .create_text_object(
                    PdfPoints::new(72.0),
                    PdfPoints::new(*y),
                    *text,
                    font,
                    PdfPoints::new(14.0),
                )
                .expect("text");
        }
    }
    doc.to_bytes().expect("save")
}

/// One page: a line with the secret in the middle, and a line without.
pub fn secret_line_pdf() -> Vec<u8> {
    text_pdf(&[&[
        (&format!("Call me at {SECRET} tomorrow please"), 700.0),
        ("Nothing to hide on this line", 650.0),
    ]])
}

/// The left half of [`halves_image_pdf`]'s image is this color.
pub const LEFT: [u8; 4] = [250, 10, 20, 255];
/// The right half of [`halves_image_pdf`]'s image is this color.
pub const RIGHT: [u8; 4] = [30, 40, 250, 255];

/// One page with a 200 x 200 pt image at (100, 400): red on the left half,
/// blue on the right.
pub fn halves_image_pdf() -> Vec<u8> {
    let mut doc = Document::new_empty().expect("PDFium");
    let mut page = doc
        .pdf_mut()
        .pages_mut()
        .create_page_at_end(PdfPagePaperSize::from_points(
            PdfPoints::new(612.0),
            PdfPoints::new(792.0),
        ))
        .expect("page");
    let img = RgbaImage::from_fn(100, 100, |x, _| Rgba(if x < 50 { LEFT } else { RIGHT }));
    page.objects_mut()
        .create_image_object(
            PdfPoints::new(100.0),
            PdfPoints::new(400.0),
            &DynamicImage::ImageRgba8(img),
            Some(PdfPoints::new(200.0)),
            Some(PdfPoints::new(200.0)),
        )
        .expect("image");
    doc.to_bytes().expect("save")
}

/// Add the secret to the info dictionary (title, author), the XMP metadata
/// and the bookmarks, next to one bookmark that is harmless.
pub fn with_secret_metadata(pdf: &[u8]) -> Vec<u8> {
    let mut doc = PdfDocument::from_bytes(pdf).expect("open");
    let info = doc
        .new_object_from_str(&format!("<< /Title (Report {SECRET}) /Author (Bob) >>"))
        .unwrap();
    let info = doc.add_object(&info).unwrap();
    doc.trailer().unwrap().dict_put("Info", info).unwrap();

    let xmp = format!("<x:xmpmeta><dc:description>{SECRET}</dc:description></x:xmpmeta>");
    let mut buf = mupdf::Buffer::new();
    std::io::Write::write_all(&mut buf, xmp.as_bytes()).unwrap();
    let dict = doc
        .new_object_from_str("<< /Type /Metadata /Subtype /XML >>")
        .unwrap();
    let xmp = doc.add_stream(&buf, Some(&dict), false).unwrap();

    let mut make = |src: String| {
        let o = doc.new_object_from_str(&src).unwrap();
        doc.add_object(&o).unwrap()
    };
    let mut first = make("<< /Title (Introduction) >>".into());
    let mut second = make(format!("<< /Title (About {SECRET}) >>"));
    let mut root = make("<< /Type /Outlines /Count 2 >>".into());
    first.dict_put("Parent", root.try_clone().unwrap()).unwrap();
    first.dict_put("Next", second.try_clone().unwrap()).unwrap();
    second
        .dict_put("Parent", root.try_clone().unwrap())
        .unwrap();
    second.dict_put("Prev", first.try_clone().unwrap()).unwrap();
    root.dict_put("First", first).unwrap();
    root.dict_put("Last", second).unwrap();

    let mut catalog = doc.catalog().unwrap();
    catalog.dict_put("Metadata", xmp).unwrap();
    catalog.dict_put("Outlines", root).unwrap();
    let mut out = Vec::new();
    doc.write_to_with_options(&mut out, PdfWriteOptions::default())
        .unwrap();
    out
}
