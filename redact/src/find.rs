// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finding what to redact: strings to rectangles, and rectangles to strings.

use crate::{normalize, Error, Rect, RedactArea, Result};
use pdfium_render::prelude::*;
use pumapdf_core::Document;

/// Smallest rectangle edge, in points, that counts as an area.
pub(crate) const MIN_EDGE: f32 = 0.01;

/// The rectangles covering each occurrence of each string, one per text
/// line, found with PDFium's text search (case-insensitive). Pages without a
/// match are left out.
pub fn find_text_areas<S: AsRef<str>>(doc: &Document, strings: &[S]) -> Result<Vec<RedactArea>> {
    let mut areas = Vec::new();
    for (index, page) in doc.pdf().pages().iter().enumerate() {
        let text = page.text()?;
        let mut rects = Vec::new();
        for needle in strings {
            let needle = needle.as_ref().trim();
            if needle.is_empty() {
                continue;
            }
            let search = text.search(needle, &PdfSearchOptions::new())?;
            while let Some(segments) = search.find_next() {
                for segment in segments.iter() {
                    let b = segment.bounds();
                    // Shrink sideways a hair so a neighbouring glyph that
                    // only touches the match is not caught.
                    let inset = 0.25_f32.min((b.right().value - b.left().value) / 4.0);
                    rects.push(Rect::new(
                        b.left().value + inset,
                        b.bottom().value,
                        b.right().value - inset,
                        b.top().value,
                    ));
                }
            }
        }
        if !rects.is_empty() {
            areas.push(RedactArea { page: index, rects });
        }
    }
    Ok(areas)
}

/// The normalized text of the characters whose centers lie inside `areas`,
/// one string per contiguous run. Used to decide which bookmarks, form values
/// and annotations repeat the redacted text.
pub fn redacted_fragments(doc: &Document, areas: &[RedactArea]) -> Result<Vec<String>> {
    let count = doc.page_count();
    let mut out: Vec<String> = Vec::new();
    for area in areas {
        if area.page >= count {
            return Err(Error::NoSuchPage {
                page: area.page + 1,
                count,
            });
        }
        let page = doc.pdf().pages().get(area.page as PdfPageIndex)?;
        let text = page.text()?;
        let mut run = String::new();
        let mut flush = |run: &mut String| {
            let n = normalize(run);
            if !n.is_empty() && !out.contains(&n) {
                out.push(n);
            }
            run.clear();
        };
        for ch in text.chars().iter() {
            if ch.is_generated().unwrap_or(false) {
                continue;
            }
            let Ok(b) = ch.loose_bounds() else { continue };
            let (cx, cy) = (
                (b.left().value + b.right().value) / 2.0,
                (b.bottom().value + b.top().value) / 2.0,
            );
            if area.rects.iter().any(|r| r.contains(cx, cy)) {
                if let Some(c) = ch.unicode_char() {
                    run.push(c);
                }
            } else {
                flush(&mut run);
            }
        }
        flush(&mut run);
    }
    Ok(out)
}
