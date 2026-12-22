// SPDX-License-Identifier: AGPL-3.0-or-later
//! Checking a redacted file with a second engine (PDFium).

use crate::{normalize, Error, RedactArea, Result};
use mupdf::pdf::{PdfDocument, PdfWriteOptions};
use pdfium_render::prelude::*;
use pumapdf_core::Document;

/// Pixels per point used to render each area.
const RENDER_SCALE: f32 = 2.0;
/// Share of an area's pixels that must be black.
const MIN_BLACK: f32 = 0.99;
/// A string with fewer visible characters than this is not searched for in
/// text, metadata or raw bytes: it would match unrelated content. The
/// character and render checks still cover it.
const MIN_SEARCH_CHARS: usize = 3;

/// One thing that went wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// Where it was found: `text`, `annotation`, `form`, `metadata`,
    /// `bookmark`, `raw`, `char-in-area` or `not-black`.
    pub kind: &'static str,
    pub detail: String,
}

/// The result of [`verify`]; empty `failures` means every check passed.
#[derive(Debug, Clone, Default)]
pub struct VerifyReport {
    pub failures: Vec<Failure>,
}

impl VerifyReport {
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty()
    }

    /// `Err` listing every failure, or `Ok`.
    pub fn ensure(&self) -> Result<()> {
        if self.is_ok() {
            return Ok(());
        }
        let list: Vec<String> = self
            .failures
            .iter()
            .map(|f| format!("{}: {}", f.kind, f.detail))
            .collect();
        Err(Error::Verify(list.join("; ")))
    }

    fn fail(&mut self, kind: &'static str, detail: String) {
        self.failures.push(Failure { kind, detail });
    }
}

/// Check `output` after redaction.
///
/// - No string in `redacted_strings` (compared case-insensitively with
///   whitespace collapsed, and again with all whitespace removed) appears in
///   page text, annotation contents, form values, document metadata or
///   bookmarks, nor in the raw file bytes, with and without stream
///   decompression (also as UTF-16BE).
/// - No visible character has its center inside an area.
/// - Each area, rendered, is at least 99% black.
///
/// Limits: the raw scan finds only strings stored contiguously, so text split
/// by kerning in a content stream is not found there (the PDFium text check
/// does find it); the render check assumes the area lies on the page.
pub fn verify(
    output: &[u8],
    areas: &[RedactArea],
    redacted_strings: &[String],
) -> Result<VerifyReport> {
    let mut report = VerifyReport::default();
    let needles: Vec<String> = redacted_strings
        .iter()
        .map(|s| normalize(s))
        .filter(|s| s.chars().filter(|c| !c.is_whitespace()).count() >= MIN_SEARCH_CHARS)
        .collect();
    let doc = Document::from_bytes(output.to_vec(), None)?;
    let count = doc.page_count();

    check_document(&doc, &needles, &mut report)?;
    for area in areas {
        if area.page >= count {
            return Err(Error::NoSuchPage {
                page: area.page + 1,
                count,
            });
        }
        check_area(&doc, area, &mut report)?;
    }
    check_raw(output, &needles, &mut report)?;
    Ok(report)
}

fn hit(haystack: &str, needle: &str) -> bool {
    let h = normalize(haystack);
    let squash = |s: &str| s.split_whitespace().collect::<String>();
    h.contains(needle) || squash(&h).contains(&squash(needle))
}

fn check_text(
    report: &mut VerifyReport,
    kind: &'static str,
    place: &str,
    text: &str,
    needles: &[String],
) {
    for n in needles {
        if hit(text, n) {
            report.fail(kind, format!("{place} still contains \"{n}\""));
        }
    }
}

fn check_document(doc: &Document, needles: &[String], report: &mut VerifyReport) -> Result<()> {
    let pdf = doc.pdf();
    for tag in pdf.metadata().iter() {
        check_text(
            report,
            "metadata",
            &format!("{:?}", tag.tag_type()),
            tag.value(),
            needles,
        );
    }
    for bookmark in pdf.bookmarks().iter() {
        if let Some(title) = bookmark.title() {
            check_text(report, "bookmark", "a bookmark title", &title, needles);
        }
    }
    for (i, page) in pdf.pages().iter().enumerate() {
        let place = format!("page {}", i + 1);
        check_text(report, "text", &place, &page.text()?.all(), needles);
        for annot in page.annotations().iter() {
            if let Some(c) = annot.contents() {
                check_text(report, "annotation", &place, &c, needles);
            }
            if let Some(v) = annot.as_form_field().and_then(field_value) {
                check_text(report, "form", &place, &v, needles);
            }
        }
    }
    Ok(())
}

fn field_value(field: &PdfFormField) -> Option<String> {
    field
        .as_text_field()
        .and_then(|f| f.value())
        .or_else(|| field.as_combo_box_field().and_then(|f| f.value()))
        .or_else(|| field.as_list_box_field().and_then(|f| f.value()))
}

fn check_area(doc: &Document, area: &RedactArea, report: &mut VerifyReport) -> Result<()> {
    let page = doc.pdf().pages().get(area.page as PdfPageIndex)?;
    let place = area.page + 1;

    for ch in page.text()?.chars().iter() {
        if ch.is_generated().unwrap_or(false) || ch.unicode_char().map_or(true, char::is_whitespace)
        {
            continue;
        }
        let Ok(b) = ch.loose_bounds() else { continue };
        let (cx, cy) = (
            (b.left().value + b.right().value) / 2.0,
            (b.bottom().value + b.top().value) / 2.0,
        );
        if area.rects.iter().any(|r| r.contains(cx, cy)) {
            report.fail(
                "char-in-area",
                format!(
                    "page {place} has {:?} inside a redaction area",
                    ch.unicode_char().unwrap_or(' ')
                ),
            );
        }
    }

    let config = PdfRenderConfig::new()
        .scale_page_by_factor(RENDER_SCALE)
        .set_clear_color(PdfColor::WHITE)
        .render_form_data(true)
        .render_annotations(true);
    let image = page.render_with_config(&config)?.as_image()?.into_rgba8();
    let (iw, ih) = (image.width() as i32, image.height() as i32);
    for r in &area.rects {
        let a = page.points_to_pixels(PdfPoints::new(r.left), PdfPoints::new(r.bottom), &config)?;
        let b = page.points_to_pixels(PdfPoints::new(r.right), PdfPoints::new(r.top), &config)?;
        // Skip the outermost pixel row and column: edges are anti-aliased.
        let x0 = (a.0.min(b.0) + 1).clamp(0, iw);
        let x1 = (a.0.max(b.0) - 1).clamp(0, iw);
        let y0 = (a.1.min(b.1) + 1).clamp(0, ih);
        let y1 = (a.1.max(b.1) - 1).clamp(0, ih);
        let total = ((x1 - x0).max(0) * (y1 - y0).max(0)) as f32;
        if total == 0.0 {
            continue;
        }
        let mut dark = 0u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let p = image.get_pixel(x as u32, y as u32).0;
                if p[0] < 40 && p[1] < 40 && p[2] < 40 {
                    dark += 1;
                }
            }
        }
        let share = dark as f32 / total;
        if share < MIN_BLACK {
            report.fail(
                "not-black",
                format!(
                    "an area on page {place} is only {:.0}% black",
                    share * 100.0
                ),
            );
        }
    }
    Ok(())
}

/// Search the file bytes, then the file with every stream decompressed, for
/// each needle as Latin-1/UTF-8 and as UTF-16BE.
fn check_raw(output: &[u8], needles: &[String], report: &mut VerifyReport) -> Result<()> {
    if needles.is_empty() {
        return Ok(());
    }
    let mut inflated = Vec::new();
    let mut opts = PdfWriteOptions::default();
    opts.set_decompress(true)
        .set_compress(false)
        .set_ascii(false);
    PdfDocument::from_bytes(output)?.write_to_with_options(&mut inflated, opts)?;
    for (label, bytes) in [("file bytes", output), ("decompressed streams", &inflated)] {
        // The bytes as they are, and the text of every string in them.
        let mut haystacks = vec![bytes.to_ascii_lowercase()];
        haystacks.extend(string_groups(bytes).iter().map(|g| g.to_ascii_lowercase()));
        for n in needles {
            let utf8 = n.as_bytes().to_ascii_lowercase();
            let utf16: Vec<u8> = n.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
            if haystacks
                .iter()
                .any(|h| contains(h, &utf8) || contains(h, &utf16))
            {
                report.fail("raw", format!("{label} contain \"{n}\""));
            }
        }
    }
    Ok(())
}

/// The decoded text of the `<hex>` and `(literal)` strings in PDF syntax.
/// The strings of one `[ ... ]` array (a `TJ` operand, where kerning splits
/// a word into pieces) are joined into one group; every other string is its
/// own group. Not a full parser: nested parentheses and escapes are handled,
/// dictionaries and streams of binary data may yield stray groups.
fn string_groups(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut groups = Vec::new();
    let mut array: Option<Vec<u8>> = None;
    let mut i = 0;
    while i < bytes.len() {
        let mut piece: Option<Vec<u8>> = None;
        match bytes[i] {
            b'[' => array = Some(Vec::new()),
            b']' => groups.extend(array.take().filter(|a| !a.is_empty())),
            b'<' if bytes.get(i + 1) != Some(&b'<') => {
                let end = bytes[i + 1..].iter().position(|&b| b == b'>');
                if let Some(end) = end {
                    let hex: Vec<u8> = bytes[i + 1..i + 1 + end]
                        .iter()
                        .copied()
                        .filter(|b| !b.is_ascii_whitespace())
                        .collect();
                    if hex.iter().all(u8::is_ascii_hexdigit) {
                        let v: Vec<u8> = hex
                            .chunks(2)
                            .map(|c| {
                                let s = std::str::from_utf8(c).unwrap_or("0");
                                u8::from_str_radix(s, 16).unwrap_or(0)
                                    << if c.len() == 1 { 4 } else { 0 }
                            })
                            .collect();
                        piece = Some(v);
                        i += end + 1;
                    }
                }
            }
            b'(' => {
                let (mut depth, mut v, mut j) = (1, Vec::new(), i + 1);
                while j < bytes.len() && depth > 0 {
                    match bytes[j] {
                        b'\\' if j + 1 < bytes.len() => {
                            j += 1;
                            v.push(match bytes[j] {
                                b'n' => b'\n',
                                b'r' => b'\r',
                                b't' => b'\t',
                                other => other,
                            });
                        }
                        b'(' => {
                            depth += 1;
                            v.push(b'(');
                        }
                        b')' => {
                            depth -= 1;
                            if depth > 0 {
                                v.push(b')');
                            }
                        }
                        other => v.push(other),
                    }
                    j += 1;
                }
                piece = Some(v);
                i = j - 1;
            }
            _ => {}
        }
        if let Some(p) = piece {
            match array.as_mut() {
                Some(a) => a.extend_from_slice(&p),
                None => groups.push(p),
            }
        }
        i += 1;
    }
    groups
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}
