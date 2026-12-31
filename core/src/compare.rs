// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compare two PDFs page by page: a line diff of each page's text and,
//! optionally, a pixel diff of the rendered pages. The result is a
//! [`CompareReport`] that prints as text or JSON.

use crate::{Document, Result};
use image::{Rgba, RgbaImage};
use std::fmt::Write as _;

/// What to compare and how.
#[derive(Debug, Clone)]
pub struct CompareOptions {
    /// Also render both pages and compare the pixels.
    pub visual: bool,
    /// Resolution for the visual comparison.
    pub dpi: f32,
    /// A pixel differs when any color channel differs by more than this.
    pub threshold: u8,
    /// Keep the diff picture of each page that differs (red marks changes).
    pub keep_images: bool,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            visual: false,
            dpi: 72.0,
            threshold: 16,
            keep_images: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    /// In the first document only.
    Removed,
    /// In the second document only.
    Added,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// Result of a pixel comparison of one page.
#[derive(Debug, Clone, PartialEq)]
pub struct VisualDiff {
    pub differing_pixels: u64,
    pub total_pixels: u64,
    /// The two pages render at different sizes; the smaller was padded with white.
    pub size_mismatch: bool,
    /// Left, top, right, bottom (exclusive) of the differing area, in pixels.
    pub bounds: Option<[u32; 4]>,
}

impl VisualDiff {
    /// Share of pixels that differ, 0.0 to 1.0.
    pub fn ratio(&self) -> f64 {
        if self.total_pixels == 0 {
            0.0
        } else {
            self.differing_pixels as f64 / self.total_pixels as f64
        }
    }
    pub fn identical(&self) -> bool {
        self.differing_pixels == 0 && !self.size_mismatch
    }
}

/// How one page (one-based `page`) compares.
#[derive(Debug, Clone)]
pub struct PageDiff {
    pub page: usize,
    pub in_a: bool,
    pub in_b: bool,
    /// Only the lines that changed, plus nothing else; empty when the text is equal.
    pub text_changes: Vec<DiffLine>,
    pub visual: Option<VisualDiff>,
    /// Set when [`CompareOptions::keep_images`] is on and the page differs visually.
    pub diff_image: Option<RgbaImage>,
}

impl PageDiff {
    pub fn text_equal(&self) -> bool {
        self.text_changes.is_empty()
    }
    pub fn identical(&self) -> bool {
        self.in_a
            && self.in_b
            && self.text_equal()
            && self.visual.as_ref().map_or(true, VisualDiff::identical)
    }
}

#[derive(Debug, Clone)]
pub struct CompareReport {
    pub pages_a: usize,
    pub pages_b: usize,
    pub pages: Vec<PageDiff>,
}

impl CompareReport {
    pub fn identical(&self) -> bool {
        self.pages.iter().all(PageDiff::identical)
    }

    /// Pages (one-based) that differ in any way.
    pub fn differing_pages(&self) -> Vec<usize> {
        self.pages
            .iter()
            .filter(|p| !p.identical())
            .map(|p| p.page)
            .collect()
    }

    /// A readable report; unchanged pages get one line.
    pub fn to_text(&self, name_a: &str, name_b: &str) -> String {
        let mut s = format!(
            "--- {name_a} ({} pages)\n+++ {name_b} ({} pages)\n",
            self.pages_a, self.pages_b
        );
        for p in &self.pages {
            if p.identical() {
                let _ = writeln!(s, "Page {}: identical", p.page);
                continue;
            }
            if !p.in_a || !p.in_b {
                let only = if p.in_a { name_a } else { name_b };
                let _ = writeln!(s, "Page {}: only in {only}", p.page);
            } else {
                let _ = writeln!(s, "Page {}: differs", p.page);
            }
            for l in &p.text_changes {
                let sign = if l.kind == DiffKind::Removed {
                    '-'
                } else {
                    '+'
                };
                let _ = writeln!(s, "  {sign} {}", l.text);
            }
            if let Some(v) = &p.visual {
                if !v.identical() {
                    let _ = write!(
                        s,
                        "  visual: {} of {} pixels differ ({:.2}%)",
                        v.differing_pixels,
                        v.total_pixels,
                        v.ratio() * 100.0
                    );
                    if v.size_mismatch {
                        s.push_str(", page sizes differ");
                    }
                    s.push('\n');
                }
            }
        }
        let diff = self.differing_pages();
        if diff.is_empty() {
            s.push_str("The documents are identical.\n");
        } else {
            let _ = writeln!(s, "{} of {} pages differ.", diff.len(), self.pages.len());
        }
        s
    }

    /// The report as JSON (no diff pictures).
    pub fn to_json(&self, name_a: &str, name_b: &str) -> String {
        let mut s = format!(
            "{{\"a\":{},\"b\":{},\"pages_a\":{},\"pages_b\":{},\"identical\":{},\"pages\":[",
            json_string(name_a),
            json_string(name_b),
            self.pages_a,
            self.pages_b,
            self.identical()
        );
        for (i, p) in self.pages.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let changes: Vec<String> = p
                .text_changes
                .iter()
                .map(|l| {
                    format!(
                        "{{\"change\":\"{}\",\"text\":{}}}",
                        if l.kind == DiffKind::Removed {
                            "removed"
                        } else {
                            "added"
                        },
                        json_string(&l.text)
                    )
                })
                .collect();
            let visual = match &p.visual {
                None => "null".to_string(),
                Some(v) => format!(
                    "{{\"differing_pixels\":{},\"total_pixels\":{},\"ratio\":{:.6},\"size_mismatch\":{}}}",
                    v.differing_pixels,
                    v.total_pixels,
                    v.ratio(),
                    v.size_mismatch
                ),
            };
            let _ = write!(
                s,
                "{{\"page\":{},\"in_a\":{},\"in_b\":{},\"identical\":{},\"text_changes\":[{}],\"visual\":{}}}",
                p.page,
                p.in_a,
                p.in_b,
                p.identical(),
                changes.join(","),
                visual
            );
        }
        s.push_str("]}");
        s
    }
}

pub fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Longest-common-subsequence line diff. Equal lines are returned as
/// [`DiffKind::Same`]. shortcut: O(n*m) memory; pages are short, and above
/// 4 million cells the whole text is reported as replaced.
pub fn diff_lines(a: &[String], b: &[String]) -> Vec<DiffLine> {
    let line = |kind, t: &String| DiffLine {
        kind,
        text: t.clone(),
    };
    // Trim the common head and tail first: most pages differ in a few lines.
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut out: Vec<DiffLine> = a[..head].iter().map(|t| line(DiffKind::Same, t)).collect();
    if (ma.len() + 1) * (mb.len() + 1) > 4_000_000 {
        out.extend(ma.iter().map(|t| line(DiffKind::Removed, t)));
        out.extend(mb.iter().map(|t| line(DiffKind::Added, t)));
    } else {
        let w = mb.len() + 1;
        let mut lcs = vec![0u32; (ma.len() + 1) * w];
        for i in (0..ma.len()).rev() {
            for j in (0..mb.len()).rev() {
                lcs[i * w + j] = if ma[i] == mb[j] {
                    lcs[(i + 1) * w + j + 1] + 1
                } else {
                    lcs[(i + 1) * w + j].max(lcs[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < ma.len() || j < mb.len() {
            if i < ma.len() && j < mb.len() && ma[i] == mb[j] {
                out.push(line(DiffKind::Same, &ma[i]));
                i += 1;
                j += 1;
            } else if j == mb.len() || (i < ma.len() && lcs[(i + 1) * w + j] >= lcs[i * w + j + 1])
            {
                out.push(line(DiffKind::Removed, &ma[i]));
                i += 1;
            } else {
                out.push(line(DiffKind::Added, &mb[j]));
                j += 1;
            }
        }
    }
    out.extend(a[a.len() - tail..].iter().map(|t| line(DiffKind::Same, t)));
    out
}

/// Compare two pictures. The smaller is padded with white at the bottom and
/// right. Returns the numbers and a picture: a faint copy of `a` with the
/// differing pixels in red.
pub fn diff_images(a: &RgbaImage, b: &RgbaImage, threshold: u8) -> (VisualDiff, RgbaImage) {
    let (w, h) = (a.width().max(b.width()), a.height().max(b.height()));
    let white = Rgba([255, 255, 255, 255]);
    let px = |img: &RgbaImage, x, y| {
        if x < img.width() && y < img.height() {
            *img.get_pixel(x, y)
        } else {
            white
        }
    };
    let mut out = RgbaImage::new(w, h);
    let (mut count, mut bounds) = (0u64, None::<[u32; 4]>);
    for y in 0..h {
        for x in 0..w {
            let (p, q) = (px(a, x, y), px(b, x, y));
            let differs = (0..3).any(|c| p.0[c].abs_diff(q.0[c]) > threshold);
            if differs {
                count += 1;
                bounds = Some(match bounds {
                    None => [x, y, x + 1, y + 1],
                    Some([l, t, r, bt]) => [l.min(x), t.min(y), r.max(x + 1), bt.max(y + 1)],
                });
                out.put_pixel(x, y, Rgba([220, 20, 20, 255]));
            } else {
                // 25% of the original, so the page stays recognizable.
                let f = |c: u8| 255 - ((255 - c as u32) / 4) as u8;
                out.put_pixel(x, y, Rgba([f(p.0[0]), f(p.0[1]), f(p.0[2]), 255]));
            }
        }
    }
    let v = VisualDiff {
        differing_pixels: count,
        total_pixels: w as u64 * h as u64,
        size_mismatch: a.dimensions() != b.dimensions(),
        bounds,
    };
    (v, out)
}

/// A page's text as trimmed lines with inner whitespace collapsed; blank lines dropped.
fn page_lines(doc: &Document, page: usize) -> Result<Vec<String>> {
    Ok(doc
        .plain_text(page)?
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect())
}

/// Compare `a` with `b` page by page. Pages are matched by number; pages one
/// document has beyond the other's end are reported as present in one only.
pub fn compare(a: &Document, b: &Document, opts: &CompareOptions) -> Result<CompareReport> {
    let (na, nb) = (a.page_count(), b.page_count());
    let mut pages = Vec::new();
    for i in 0..na.max(nb) {
        let (in_a, in_b) = (i < na, i < nb);
        let la = if in_a { page_lines(a, i)? } else { vec![] };
        let lb = if in_b { page_lines(b, i)? } else { vec![] };
        let text_changes = diff_lines(&la, &lb)
            .into_iter()
            .filter(|l| l.kind != DiffKind::Same)
            .collect();
        let (mut visual, mut diff_image) = (None, None);
        if opts.visual && in_a && in_b {
            let (v, img) = diff_images(
                &a.render_dpi(i, opts.dpi)?,
                &b.render_dpi(i, opts.dpi)?,
                opts.threshold,
            );
            if opts.keep_images && !v.identical() {
                diff_image = Some(img);
            }
            visual = Some(v);
        }
        pages.push(PageDiff {
            page: i + 1,
            in_a,
            in_b,
            text_changes,
            visual,
            diff_image,
        });
    }
    Ok(CompareReport {
        pages_a: na,
        pages_b: nb,
        pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::{numbered_pdf, pdf_with, Item};

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn line_diff_finds_changes() {
        let d = diff_lines(&v(&["a", "b", "c", "d"]), &v(&["a", "c", "x", "d"]));
        let changes: Vec<_> = d
            .iter()
            .filter(|l| l.kind != DiffKind::Same)
            .map(|l| (l.kind, l.text.as_str()))
            .collect();
        assert_eq!(
            changes,
            vec![(DiffKind::Removed, "b"), (DiffKind::Added, "x")]
        );
        assert!(diff_lines(&v(&["a"]), &v(&["a"]))
            .iter()
            .all(|l| l.kind == DiffKind::Same));
        assert_eq!(diff_lines(&[], &v(&["z"])).len(), 1);
    }

    #[test]
    fn pixel_diff_marks_changed_pixels() {
        let a = RgbaImage::from_pixel(10, 10, Rgba([255, 255, 255, 255]));
        let mut b = a.clone();
        b.put_pixel(2, 3, Rgba([0, 0, 0, 255]));
        b.put_pixel(4, 5, Rgba([250, 250, 250, 255])); // under the threshold
        let (d, img) = diff_images(&a, &b, 16);
        assert_eq!(d.differing_pixels, 1);
        assert_eq!(d.bounds, Some([2, 3, 3, 4]));
        assert_eq!(img.get_pixel(2, 3).0[0], 220);
        assert!(diff_images(&a, &a, 0).0.identical());
        // A bigger picture counts as different even if the extra area is white.
        let big = RgbaImage::from_pixel(12, 10, Rgba([255, 255, 255, 255]));
        let (d, _) = diff_images(&a, &big, 0);
        assert!(d.size_mismatch && !d.identical());
    }

    #[test]
    fn documents_compare_by_page() {
        let a = numbered_pdf(3);
        let b = numbered_pdf(3);
        let r = compare(&a, &b, &CompareOptions::default()).unwrap();
        assert!(r.identical());
        assert!(r.to_text("a.pdf", "b.pdf").contains("identical"));

        // Page 2 changed, page 4 added.
        let mut b = pdf_with(vec![
            vec![Item::text(72.0, 700.0, 24.0, "Page 1")],
            vec![Item::text(72.0, 700.0, 24.0, "Page two")],
            vec![Item::text(72.0, 700.0, 24.0, "Page 3")],
            vec![Item::text(72.0, 700.0, 24.0, "Extra")],
        ]);
        let opts = CompareOptions {
            visual: true,
            keep_images: true,
            ..Default::default()
        };
        let r = compare(&a, &b, &opts).unwrap();
        assert_eq!(r.differing_pages(), vec![2, 4]);
        let p2 = &r.pages[1];
        assert_eq!(p2.text_changes.len(), 2);
        assert!(p2.visual.as_ref().unwrap().differing_pixels > 0);
        assert!(p2.diff_image.is_some());
        assert!(r.pages[0].visual.as_ref().unwrap().identical());
        assert!(!r.pages[3].in_a && r.pages[3].in_b);
        let text = r.to_text("a", "b");
        assert!(text.contains("Page 2: differs") && text.contains("Page 4: only in b"));
        let json = r.to_json("a", "b");
        assert!(json.contains("\"identical\":false") && json.contains("\"change\":\"added\""));
        b.remove_pages(&[3]).unwrap();
        assert_eq!(compare(&a, &b, &opts).unwrap().differing_pages(), vec![2]);
    }
}
