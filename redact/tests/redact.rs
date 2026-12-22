// SPDX-License-Identifier: AGPL-3.0-or-later
use pdfium_render::prelude::*;
use pumapdf_core::Document;
use pumapdf_redact::testing::*;
use pumapdf_redact::{
    find_text_areas, redact, redact_with_report, verify, ImageMode, Rect, RedactArea, RedactOptions,
};

fn open(bytes: &[u8]) -> Document {
    Document::from_bytes(bytes.to_vec(), None).unwrap()
}

fn kinds(report: &pumapdf_redact::VerifyReport) -> Vec<&'static str> {
    let mut k: Vec<_> = report.failures.iter().map(|f| f.kind).collect();
    k.dedup();
    k
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn a_word_in_the_middle_of_a_line_goes_and_the_rest_stays() {
    let input = secret_line_pdf();
    let areas = find_text_areas(&open(&input), &[SECRET]).unwrap();
    assert_eq!(areas.len(), 1);
    assert_eq!(areas[0].rects.len(), 1);

    let out = redact_with_report(&input, &areas, &RedactOptions::default()).unwrap();
    let text = open(&out.bytes).page_text(0).unwrap();
    assert!(!text.contains(SECRET), "{text:?}");
    assert!(text.contains("Call me at"), "{text:?}");
    assert!(text.contains("tomorrow please"), "{text:?}");
    assert!(text.contains("Nothing to hide on this line"), "{text:?}");
    assert!(out.strings.iter().any(|s| s == SECRET));

    let report = verify(&out.bytes, &areas, &out.strings).unwrap();
    assert!(report.is_ok(), "{:?}", report.failures);
}

#[test]
fn the_output_is_one_complete_file_without_the_old_objects() {
    let input = with_secret_metadata(&secret_line_pdf());
    assert!(
        contains(&input, b"Report"),
        "control: the info is in the input"
    );
    let areas = find_text_areas(&open(&input), &[SECRET]).unwrap();
    let out = redact(&input, &areas, &RedactOptions::default()).unwrap();
    let count = |n: &[u8]| out.windows(n.len()).filter(|w| *w == n).count();
    assert_eq!(count(b"%%EOF"), 1, "not an incremental update");
    assert_eq!(count(b"startxref"), 1);
    assert!(!contains(&out, b"Report"), "the info dictionary is gone");
}

#[test]
fn metadata_xmp_and_bookmarks_with_the_secret_are_scrubbed() {
    let input = with_secret_metadata(&secret_line_pdf());
    let areas = find_text_areas(&open(&input), &[SECRET]).unwrap();

    // Without sanitizing, verification finds the secret in the leftovers.
    let loose = RedactOptions {
        sanitize: false,
        ..Default::default()
    };
    let kept = redact_with_report(&input, &areas, &loose).unwrap();
    let report = verify(&kept.bytes, &areas, &kept.strings).unwrap();
    let k = kinds(&report);
    assert!(
        k.contains(&"metadata") && k.contains(&"bookmark"),
        "{:?}",
        report.failures
    );

    let clean = redact_with_report(&input, &areas, &RedactOptions::default()).unwrap();
    let report = verify(&clean.bytes, &areas, &clean.strings).unwrap();
    assert!(report.is_ok(), "{:?}", report.failures);
    let doc = open(&clean.bytes);
    let titles: Vec<String> = doc
        .pdf()
        .bookmarks()
        .iter()
        .filter_map(|b| b.title())
        .collect();
    assert_eq!(titles, ["Introduction"], "only the harmless bookmark stays");
    assert_eq!(doc.pdf().metadata().iter().count(), 0, "no info entries");
}

#[test]
fn an_image_is_blanked_only_under_the_area() {
    let input = halves_image_pdf();
    // The left half of the image: x 100..200, y 400..600.
    let areas = [RedactArea {
        page: 0,
        rects: vec![Rect::new(100.0, 400.0, 200.0, 600.0)],
    }];
    let out = redact(&input, &areas, &RedactOptions::default()).unwrap();
    let report = verify(&out, &areas, &[]).unwrap();
    assert!(report.is_ok(), "{:?}", report.failures);

    let img = open(&out).render(0, 1.0).unwrap();
    // PDF y 500 is pixel row 792 - 500.
    assert_eq!(img.get_pixel(150, 292).0[..3], [0, 0, 0], "covered half");
    let right = img.get_pixel(250, 292).0;
    assert!(
        right[2] > 200 && right[0] < 60,
        "uncovered half stays: {right:?}"
    );

    // The original red pixels are gone from the file, not just hidden.
    let inflated = decompressed(&out);
    let red: Vec<u8> = LEFT[..3].iter().copied().cycle().take(30).collect();
    let blue: Vec<u8> = RIGHT[..3].iter().copied().cycle().take(30).collect();
    assert!(
        contains(&decompressed(&input), &red),
        "control: red in input"
    );
    assert!(!contains(&inflated, &red), "red pixels left in the output");
    assert!(contains(&inflated, &blue), "the right half is kept");
}

#[test]
fn removing_images_deletes_any_image_the_area_touches() {
    let input = halves_image_pdf();
    let areas = [RedactArea {
        page: 0,
        rects: vec![Rect::new(150.0, 450.0, 160.0, 460.0)],
    }];
    let options = RedactOptions {
        images: ImageMode::Remove,
        ..Default::default()
    };
    let out = redact(&input, &areas, &options).unwrap();
    let inflated = decompressed(&out);
    let blue: Vec<u8> = RIGHT[..3].iter().copied().cycle().take(30).collect();
    assert!(!contains(&inflated, &blue), "the whole image is gone");
}

fn decompressed(pdf: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut opts = mupdf::pdf::PdfWriteOptions::default();
    opts.set_decompress(true).set_compress(false);
    mupdf::pdf::PdfDocument::from_bytes(pdf)
        .unwrap()
        .write_to_with_options(&mut out, opts)
        .unwrap();
    out
}

#[test]
fn a_black_rectangle_laid_over_the_text_fails_verification() {
    let input = secret_line_pdf();
    let areas = find_text_areas(&open(&input), &[SECRET]).unwrap();
    let r = areas[0].rects[0];

    let mut doc = open(&input);
    let mut page = doc.pdf_mut().pages().get(0).unwrap();
    page.objects_mut()
        .create_path_object_rect(
            PdfRect::new_from_values(r.bottom, r.left, r.top, r.right),
            None,
            None,
            Some(PdfColor::BLACK),
        )
        .unwrap();
    drop(page);
    let naive = doc.to_bytes().unwrap();

    // It looks redacted when rendered ...
    let report = verify(&naive, &areas, &[SECRET.to_string()]).unwrap();
    let k = kinds(&report);
    // ... but the text is still there.
    assert!(!report.is_ok());
    assert!(k.contains(&"text"), "{:?}", report.failures);
    assert!(k.contains(&"char-in-area"), "{:?}", report.failures);
    assert!(k.contains(&"raw"), "{:?}", report.failures);
    assert!(!k.contains(&"not-black"), "the bar itself is black");
    assert!(report.ensure().is_err());
}

#[test]
fn vector_paths_inside_an_area_are_removed_when_asked() {
    let mut doc = open(&secret_line_pdf());
    {
        let mut page = doc.pdf_mut().pages().get(0).unwrap();
        for (l, b, r, t) in [(300.0, 300.0, 320.0, 320.0), (400.0, 300.0, 420.0, 320.0)] {
            page.objects_mut()
                .create_path_object_rect(
                    PdfRect::new_from_values(b, l, t, r),
                    None,
                    None,
                    Some(PdfColor::new(31, 116, 201, 255)),
                )
                .unwrap();
        }
    }
    let input = doc.to_bytes().unwrap();
    let areas = [RedactArea {
        page: 0,
        rects: vec![Rect::new(290.0, 290.0, 330.0, 330.0)],
    }];
    let blue_paths = |bytes: &[u8]| {
        let d = open(bytes);
        let page = d.pdf().pages().get(0).unwrap();
        page.objects()
            .iter()
            .filter(|o| {
                o.as_path_object()
                    .and_then(|p| p.fill_color().ok())
                    .is_some_and(|c| (c.red(), c.green(), c.blue()) == (31, 116, 201))
            })
            .count()
    };
    assert_eq!(blue_paths(&input), 2);
    let with = redact(&input, &areas, &RedactOptions::default()).unwrap();
    assert_eq!(blue_paths(&with), 1, "only the one outside the area stays");
    let without = redact(
        &input,
        &areas,
        &RedactOptions {
            paths: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(blue_paths(&without), 2);
}

#[test]
fn bad_areas_are_refused() {
    let input = secret_line_pdf();
    let off = [RedactArea {
        page: 4,
        rects: vec![Rect::new(0.0, 0.0, 10.0, 10.0)],
    }];
    let err = redact(&input, &off, &RedactOptions::default()).unwrap_err();
    assert!(err.to_string().contains("page 5"), "{err}");
    let empty = [RedactArea {
        page: 0,
        rects: vec![Rect::new(10.0, 10.0, 10.0, 50.0)],
    }];
    assert!(redact(&input, &empty, &RedactOptions::default()).is_err());
}

#[test]
fn annotations_that_overlap_or_repeat_the_secret_are_dropped() {
    use mupdf::pdf::{PdfAnnotationType, PdfDocument, PdfPage, PdfWriteOptions};
    let mut doc = PdfDocument::from_bytes(&secret_line_pdf()).unwrap();
    {
        let mut page: PdfPage = doc.load_page(0).unwrap().try_into().unwrap();
        // Page space is top-down: y 100 is near the top. The secret line is
        // at PDF y 700 (page-space y 92); the other notes sit far from it.
        let mut notes = [
            ("on the secret", 170.0, 80.0),
            ("mentions 123-45-6789", 300.0, 400.0),
            ("harmless", 300.0, 500.0),
        ];
        for (text, x, y) in notes.iter_mut() {
            let mut a = page.create_annotation(PdfAnnotationType::Text).unwrap();
            a.set_rect(mupdf::Rect::new(*x, *y, *x + 20.0, *y + 20.0))
                .unwrap();
            a.set_contents(text).unwrap();
        }
        page.update().unwrap();
    }
    let mut input = Vec::new();
    doc.write_to_with_options(&mut input, PdfWriteOptions::default())
        .unwrap();

    let areas = find_text_areas(&open(&input), &[SECRET]).unwrap();
    let out = redact_with_report(&input, &areas, &RedactOptions::default()).unwrap();
    let report = verify(&out.bytes, &areas, &out.strings).unwrap();
    assert!(report.is_ok(), "{:?}", report.failures);
    let doc = open(&out.bytes);
    let page = doc.pdf().pages().get(0).unwrap();
    let left: Vec<String> = page
        .annotations()
        .iter()
        .filter_map(|a| a.contents())
        .collect();
    assert_eq!(left, ["harmless"]);

    // Without sanitizing the same notes survive, and verification says so.
    let loose = RedactOptions {
        sanitize: false,
        ..Default::default()
    };
    let kept = redact_with_report(&input, &areas, &loose).unwrap();
    let report = verify(&kept.bytes, &areas, &kept.strings).unwrap();
    assert!(
        kinds(&report).contains(&"annotation"),
        "{:?}",
        report.failures
    );
}
