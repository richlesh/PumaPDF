// SPDX-License-Identifier: AGPL-3.0-or-later
//! Applying redactions with MuPDF and writing the result.

use crate::find::{redacted_fragments, MIN_EDGE};
use crate::{
    normalize, sanitize, Error, ImageMode, Rect, RedactArea, RedactOptions, Redacted, Result,
};
use mupdf::pdf::{
    PdfDocument, PdfPage, PdfRedactImageMethod, PdfRedactLineArtMethod, PdfRedactOptions,
    PdfRedactTextMethod, PdfWriteOptions,
};
use pumapdf_core::Document;

/// Remove the content under `areas` and return the new PDF. See the crate
/// docs and [`RedactOptions`].
pub fn redact(input: &[u8], areas: &[RedactArea], options: &RedactOptions) -> Result<Vec<u8>> {
    Ok(redact_with_report(input, areas, options)?.bytes)
}

/// Like [`redact`], and also returns the strings that were under the areas
/// so the caller can [`verify`](crate::verify) the output.
pub fn redact_with_report(
    input: &[u8],
    areas: &[RedactArea],
    options: &RedactOptions,
) -> Result<Redacted> {
    // PDFium reads the text under the areas; MuPDF does the removal.
    let reader = Document::from_bytes(input.to_vec(), None)?;
    let count = reader.page_count();
    let by_page = group_by_page(areas, count)?;
    let mut strings = redacted_fragments(&reader, areas)?;
    for t in &options.texts {
        let n = normalize(t);
        if !n.is_empty() && !strings.contains(&n) {
            strings.push(n);
        }
    }
    drop(reader);

    let mut doc = PdfDocument::from_bytes(input)?;
    let raw = PdfRedactOptions {
        black_boxes: true,
        image_method: match options.images {
            ImageMode::Blank => PdfRedactImageMethod::Pixels,
            ImageMode::Remove => PdfRedactImageMethod::Remove,
        },
        line_art: if options.paths {
            PdfRedactLineArtMethod::RemoveIfCovered
        } else {
            PdfRedactLineArtMethod::None
        },
        text: PdfRedactTextMethod::Remove,
    };
    for (index, rects) in &by_page {
        let mut page: PdfPage = doc.load_page(*index as i32)?.try_into()?;
        let ctm = page.ctm()?;
        for r in rects {
            let rect = mupdf::Rect::new(r.left, r.bottom, r.right, r.top).transform(&ctm);
            page.add_redact_annotation(rect)?;
        }
        page.apply_redactions_with_options(raw)?;
    }
    if options.sanitize {
        sanitize::run(&mut doc, &by_page, &strings)?;
    }

    // A full rewrite: not incremental, unreferenced objects dropped, and
    // identical objects merged (garbage level 4).
    let mut write = PdfWriteOptions::default();
    write
        .set_incremental(false)
        .set_garbage_level(4)
        .set_compress(true)
        .set_clean(true)
        .set_sanitize(options.sanitize);
    let mut bytes = Vec::new();
    doc.write_to_with_options(&mut bytes, write)?;
    Ok(Redacted { bytes, strings })
}

/// The areas as one rectangle list per page, in page order. Rejects pages
/// that do not exist and rectangles that are empty or not finite.
fn group_by_page(areas: &[RedactArea], count: usize) -> Result<Vec<(usize, Vec<Rect>)>> {
    let mut pages: Vec<(usize, Vec<Rect>)> = Vec::new();
    for area in areas {
        if area.page >= count {
            return Err(Error::NoSuchPage {
                page: area.page + 1,
                count,
            });
        }
        for r in &area.rects {
            let finite = [r.left, r.bottom, r.right, r.top]
                .iter()
                .all(|v| v.is_finite());
            if !finite || r.right - r.left < MIN_EDGE || r.top - r.bottom < MIN_EDGE {
                return Err(Error::BadArea { page: area.page });
            }
        }
        match pages.iter_mut().find(|(p, _)| *p == area.page) {
            Some((_, rects)) => rects.extend_from_slice(&area.rects),
            None => pages.push((area.page, area.rects.clone())),
        }
    }
    pages.sort_by_key(|(p, _)| *p);
    Ok(pages)
}
