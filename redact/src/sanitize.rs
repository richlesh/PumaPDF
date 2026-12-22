// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scrubbing everything outside the page content that can repeat or reveal
//! redacted text. Runs on the MuPDF document after the content is redacted.

use crate::{normalize, Rect, Result};
use mupdf::pdf::{PdfAnnotationType, PdfDocument, PdfObject, PdfPage};

/// A fragment shorter than this only matches a whole string, so a one-letter
/// fragment does not delete every bookmark that contains that letter.
const MIN_SUBSTRING: usize = 3;

pub(crate) fn run(
    doc: &mut PdfDocument,
    areas: &[(usize, Vec<Rect>)],
    strings: &[String],
) -> Result<()> {
    document_level(doc, strings)?;
    for index in 0..doc.page_count()? {
        let mut page_obj = doc.find_page(index)?;
        for key in ["Thumb", "Metadata", "PieceInfo", "AA"] {
            page_obj.dict_delete(key)?;
        }
        let rects = areas.iter().find(|(p, _)| *p as i32 == index);
        let mut page: PdfPage = doc.load_page(index)?.try_into()?;
        let ctm = page.ctm()?;
        let rects: Vec<mupdf::Rect> = rects
            .map(|(_, rs)| rs.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|r| mupdf::Rect::new(r.left, r.bottom, r.right, r.top).transform(&ctm))
            .collect();
        let overlaps = |b: mupdf::Rect| rects.iter().any(|r| overlap(r, &b));

        let mut doomed = Vec::new();
        for annot in page.annotations() {
            let drop = overlaps(annot.bounds()?)
                || annot.r#type()? == PdfAnnotationType::FileAttachment
                || annot.contents()?.is_some_and(|c| mentions(c, strings));
            if drop {
                doomed.push(annot);
            } else {
                annot.object().dict_delete("AA")?;
            }
        }
        for annot in doomed {
            page.delete_annotation(annot)?;
        }
        let mut doomed = Vec::new();
        for widget in page.widgets() {
            let by_value = widget
                .value()?
                .is_some_and(|v| mentions(&v, strings) || mentions_exact(&v, strings));
            if by_value || overlaps(widget.annotation().bounds()?) {
                doomed.push(widget);
            }
        }
        for widget in doomed {
            page.delete_widget(widget)?;
        }
        page.update()?;
    }
    Ok(())
}

/// Info dictionary, XMP, attachments, JavaScript, and bookmarks that repeat
/// redacted text.
fn document_level(doc: &mut PdfDocument, strings: &[String]) -> Result<()> {
    doc.trailer()?.dict_delete("Info")?;
    let mut catalog = doc.catalog()?;
    for key in ["Metadata", "AA", "OpenAction", "AF", "PieceInfo"] {
        catalog.dict_delete(key)?;
    }
    if let Some(mut names) = catalog.get_dict("Names")? {
        for key in ["EmbeddedFiles", "JavaScript"] {
            names.dict_delete(key)?;
        }
    }
    if let Some(mut outlines) = catalog.get_dict("Outlines")? {
        let mut budget = doc.count_objects()? as usize + 1;
        filter_outline_level(&mut outlines, strings, &mut budget)?;
    }
    Ok(())
}

/// Remove the children of `parent` whose title repeats redacted text, with
/// their descendants, and relink the rest. `budget` bounds the walk so a
/// corrupt, cyclic outline cannot loop forever.
fn filter_outline_level(
    parent: &mut PdfObject,
    strings: &[String],
    budget: &mut usize,
) -> Result<()> {
    let mut items = Vec::new();
    let mut cur = parent.get_dict("First")?;
    while let Some(item) = cur {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        cur = item.get_dict("Next")?;
        items.push(item);
    }
    let total = items.len();
    let mut kept: Vec<PdfObject> = Vec::new();
    for item in items {
        let title = item
            .get_dict("Title")?
            .map(|t| decode_text(&t.as_bytes().unwrap_or_default()))
            .unwrap_or_default();
        if !(mentions(&title, strings) || mentions_exact(&title, strings)) {
            kept.push(item);
        }
    }
    if kept.len() != total {
        parent.dict_delete("Count")?;
    }
    for i in 0..kept.len() {
        let mut item = kept[i].try_clone()?;
        filter_outline_level(&mut item, strings, budget)?;
        match i.checked_sub(1) {
            Some(p) => item.dict_put("Prev", kept[p].try_clone()?)?,
            None => item.dict_delete("Prev")?,
        }
        match kept.get(i + 1) {
            Some(n) => item.dict_put("Next", n.try_clone()?)?,
            None => item.dict_delete("Next")?,
        }
    }
    match (kept.first(), kept.last()) {
        (Some(f), Some(l)) => {
            parent.dict_put("First", f.try_clone()?)?;
            parent.dict_put("Last", l.try_clone()?)?;
        }
        _ => {
            parent.dict_delete("First")?;
            parent.dict_delete("Last")?;
        }
    }
    Ok(())
}

/// Whether `text` contains one of the (normalized) strings.
fn mentions(text: impl AsRef<str>, strings: &[String]) -> bool {
    let n = normalize(text.as_ref());
    strings
        .iter()
        .any(|s| s.chars().count() >= MIN_SUBSTRING && n.contains(s.as_str()))
}

/// Whether `text` equals one of the strings (covers fragments too short to
/// match as a substring).
fn mentions_exact(text: &str, strings: &[String]) -> bool {
    let n = normalize(text);
    !n.is_empty() && strings.iter().any(|s| *s == n)
}

fn overlap(a: &mupdf::Rect, b: &mupdf::Rect) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// A PDF text string: UTF-16BE with a byte order mark, UTF-8 with a BOM, or
/// PDFDocEncoding (treated as Latin-1, which matches it for letters, digits
/// and common punctuation).
fn decode_text(bytes: &[u8]) -> String {
    if let Some(be) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = be
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if let Some(u8s) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(u8s).into_owned()
    } else {
        bytes.iter().map(|&b| b as char).collect()
    }
}
