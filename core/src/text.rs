// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text on a page: character boxes from PDFium, grouped into words and lines
//! in reading order, plus selection by rectangle and search.
//!
//! All coordinates are PDF page space in points, with the origin at the
//! bottom left of the page and y growing upward.
//!
//! The grouping works on [`CharBox`] values alone ([`group_lines`]), so it
//! is tested on synthetic data without PDFium.
//!
//! shortcut: rotated and vertical text is not handled (it is grouped as if
//! horizontal); add a rotation-aware pass when a document needs it.

use crate::{Document, Result};
use pdfium_render::prelude::*;

/// An axis-aligned rectangle in PDF page space (points, origin bottom left).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
    pub top: f32,
}

impl Rect {
    pub fn new(left: f32, bottom: f32, right: f32, top: f32) -> Self {
        Self {
            left,
            bottom,
            right,
            top,
        }
    }

    pub fn width(&self) -> f32 {
        self.right - self.left
    }

    pub fn height(&self) -> f32 {
        self.top - self.bottom
    }

    /// The center point `(x, y)`.
    pub fn center(&self) -> (f32, f32) {
        (
            (self.left + self.right) / 2.0,
            (self.bottom + self.top) / 2.0,
        )
    }

    /// Whether the two rectangles overlap with a non-zero area.
    pub fn intersects(&self, other: &Rect) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.bottom < other.top
            && other.bottom < self.top
    }

    /// Whether the point lies inside or on the edge.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.bottom && y <= self.top
    }

    /// The smallest rectangle holding both.
    pub fn union(&self, other: &Rect) -> Rect {
        Rect {
            left: self.left.min(other.left),
            bottom: self.bottom.min(other.bottom),
            right: self.right.max(other.right),
            top: self.top.max(other.top),
        }
    }

    /// The same rectangle with its corners in order, whichever way it was
    /// dragged.
    pub fn normalized(&self) -> Rect {
        Rect {
            left: self.left.min(self.right),
            bottom: self.bottom.min(self.top),
            right: self.left.max(self.right),
            top: self.bottom.max(self.top),
        }
    }

    fn from_pdf(r: PdfRect) -> Rect {
        Rect::new(
            r.left().value,
            r.bottom().value,
            r.right().value,
            r.top().value,
        )
    }
}

/// One character on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct CharBox {
    pub ch: char,
    /// The character's cell: advance width by font ascent and descent, so
    /// boxes of one line have the same height.
    pub rect: Rect,
    /// The font size in points, after the text matrix.
    pub font_size: f32,
    pub font_name: String,
    /// CSS-style weight (400 normal, 700 bold) when PDFium reports one.
    pub weight: Option<u32>,
    pub bold: bool,
    pub italic: bool,
}

impl CharBox {
    fn size(&self) -> f32 {
        if self.font_size > 0.0 {
            self.font_size
        } else {
            self.rect.height().max(1.0)
        }
    }
}

/// A run of characters with no space inside.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub rect: Rect,
    pub chars: Vec<CharBox>,
}

impl Word {
    fn from_chars(chars: Vec<CharBox>) -> Word {
        let rect = chars
            .iter()
            .map(|c| c.rect)
            .reduce(|a, b| a.union(&b))
            .unwrap_or_default();
        Word {
            text: chars.iter().map(|c| c.ch).collect(),
            rect,
            chars,
        }
    }

    /// Whether at least half the characters are bold.
    pub fn bold(&self) -> bool {
        majority(self.chars.iter().map(|c| c.bold))
    }

    /// Whether at least half the characters are italic.
    pub fn italic(&self) -> bool {
        majority(self.chars.iter().map(|c| c.italic))
    }
}

fn majority(flags: impl Iterator<Item = bool>) -> bool {
    let (yes, all) = flags.fold((0, 0), |(y, n), f| (y + usize::from(f), n + 1));
    all > 0 && yes * 2 >= all
}

/// A line of text: words left to right.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    pub words: Vec<Word>,
    pub rect: Rect,
    /// The font size most of the line's characters have, to 0.5 pt.
    pub font_size: f32,
}

impl TextLine {
    /// The words joined by single spaces.
    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether every word is bold.
    pub fn bold(&self) -> bool {
        !self.words.is_empty() && self.words.iter().all(Word::bold)
    }
}

// ---------------------------------------------------------------------------
// Grouping
// ---------------------------------------------------------------------------

/// A non-space character and whether a space preceded it in the source text.
struct Glyph<'a> {
    c: &'a CharBox,
    space_before: bool,
}

/// A word break with no space character needs a gap this many ems wide.
const WORD_GAP_EM: f32 = 0.2;
/// Characters whose centers differ vertically by less than this many ems
/// share a line.
const SAME_LINE_EM: f32 = 0.5;
/// A column gutter is at least this many median font sizes wide.
const GUTTER_MIN_EM: f32 = 1.2;
/// Fewer glyphs than this never form columns.
const MIN_GLYPHS_FOR_COLUMNS: usize = 40;

/// Group characters into lines in reading order: top to bottom, left to
/// right, and when a vertical gutter splits the page into two columns, the
/// left column before the right. Lines that cross the gutter (titles) span
/// both columns and separate the text above them from the text below.
pub fn group_lines(chars: &[CharBox]) -> Vec<TextLine> {
    let mut glyphs = Vec::new();
    let mut space = false;
    for c in chars {
        if c.ch.is_whitespace() {
            space = true;
        } else {
            glyphs.push(Glyph {
                c,
                space_before: space,
            });
            space = false;
        }
    }
    if glyphs.is_empty() {
        return Vec::new();
    }
    let rows = cluster_rows(&glyphs);
    let gutter = find_gutter(&glyphs);
    let mut lines = Vec::new();
    match gutter {
        None => {
            for row in &rows {
                lines.extend(build_line(row, &glyphs));
            }
        }
        Some((gl, gr)) => {
            let mid = (gl + gr) / 2.0;
            let (mut left, mut right) = (Vec::new(), Vec::new());
            for row in &rows {
                let spans = row.iter().any(|&i| {
                    let r = glyphs[i].c.rect;
                    r.left < gr - 0.5 && r.right > gl + 0.5
                });
                if spans {
                    lines.append(&mut left);
                    lines.append(&mut right);
                    lines.extend(build_line(row, &glyphs));
                } else {
                    let (l, r): (Vec<usize>, Vec<usize>) = row
                        .iter()
                        .partition(|&&i| glyphs[i].c.rect.center().0 < mid);
                    left.extend(build_line(&l, &glyphs));
                    right.extend(build_line(&r, &glyphs));
                }
            }
            lines.append(&mut left);
            lines.append(&mut right);
        }
    }
    lines
}

/// Indices of glyphs grouped into rows by vertical position, top row first.
fn cluster_rows(glyphs: &[Glyph]) -> Vec<Vec<usize>> {
    struct Row {
        cy_sum: f32,
        size: f32,
        members: Vec<usize>,
    }
    impl Row {
        fn cy(&self) -> f32 {
            self.cy_sum / self.members.len() as f32
        }
    }
    let cy = |i: usize| glyphs[i].c.rect.center().1;
    let mut order: Vec<usize> = (0..glyphs.len()).collect();
    order.sort_by(|&a, &b| cy(b).total_cmp(&cy(a)));
    let mut rows: Vec<Row> = Vec::new();
    for i in order {
        let (y, size) = (cy(i), glyphs[i].c.size());
        let mut best: Option<(usize, f32)> = None;
        for (ri, row) in rows.iter().enumerate().rev() {
            let dy = (row.cy() - y).abs();
            if row.cy() - y > 3.0 * size.max(row.size) {
                break;
            }
            if dy <= SAME_LINE_EM * size.min(row.size) && best.map_or(true, |(_, d)| dy < d) {
                best = Some((ri, dy));
            }
        }
        match best {
            Some((ri, _)) => {
                let row = &mut rows[ri];
                row.cy_sum += y;
                row.size = row.size.max(size);
                row.members.push(i);
            }
            None => rows.push(Row {
                cy_sum: y,
                size,
                members: vec![i],
            }),
        }
    }
    rows.sort_by(|a, b| b.cy().total_cmp(&a.cy()));
    rows.into_iter().map(|r| r.members).collect()
}

/// The widest empty vertical strip near the middle of the text that has a
/// substantial amount of text on both sides. A few characters in the strip
/// (a title that spans both columns) are tolerated.
fn find_gutter(glyphs: &[Glyph]) -> Option<(f32, f32)> {
    let n = glyphs.len();
    if n < MIN_GLYPHS_FOR_COLUMNS {
        return None;
    }
    let min_x = glyphs
        .iter()
        .map(|g| g.c.rect.left)
        .fold(f32::INFINITY, f32::min);
    let max_x = glyphs
        .iter()
        .map(|g| g.c.rect.right)
        .fold(f32::NEG_INFINITY, f32::max);
    let width = max_x - min_x;
    if width < 50.0 {
        return None;
    }
    let mut sizes: Vec<f32> = glyphs.iter().map(|g| g.c.size()).collect();
    sizes.sort_by(f32::total_cmp);
    let min_gutter = GUTTER_MIN_EM * sizes[n / 2];
    let bins = width.ceil() as usize + 1;
    let mut cover = vec![0u32; bins];
    for g in glyphs {
        let a = ((g.c.rect.left - min_x).floor().max(0.0)) as usize;
        let b = (((g.c.rect.right - min_x).ceil()) as usize).min(bins);
        for c in cover.iter_mut().take(b).skip(a) {
            *c += 1;
        }
    }
    let tolerance = ((n as f32 * 0.01).ceil() as u32).max(2);
    let (lo, hi) = (min_x + width * 0.25, min_x + width * 0.75);
    let mut best: Option<(f32, f32)> = None;
    let mut run_start: Option<usize> = None;
    for i in 0..=bins {
        let empty = cover.get(i).is_some_and(|&c| c <= tolerance);
        match (empty, run_start) {
            (true, None) => run_start = Some(i),
            (false, Some(s)) => {
                run_start = None;
                let (a, b) = (min_x + s as f32, min_x + i as f32);
                let mid = (a + b) / 2.0;
                if b - a >= min_gutter
                    && mid >= lo
                    && mid <= hi
                    && best.map_or(true, |(x, y)| b - a > y - x)
                {
                    best = Some((a, b));
                }
            }
            _ => {}
        }
    }
    let (a, b) = best?;
    let mid = (a + b) / 2.0;
    let left = glyphs.iter().filter(|g| g.c.rect.center().0 < mid).count();
    let right = n - left;
    (left * 5 >= n && right * 5 >= n).then_some((a, b))
}

/// One line from the glyphs at `members` (any order).
fn build_line(members: &[usize], glyphs: &[Glyph]) -> Option<TextLine> {
    let mut m: Vec<&Glyph> = members.iter().map(|&i| &glyphs[i]).collect();
    if m.is_empty() {
        return None;
    }
    m.sort_by(|a, b| a.c.rect.left.total_cmp(&b.c.rect.left));
    let mut words: Vec<Vec<CharBox>> = Vec::new();
    let mut right_edge = f32::NEG_INFINITY;
    for g in &m {
        let gap = g.c.rect.left - right_edge;
        let new_word = match words.last() {
            None => true,
            Some(_) => g.space_before && gap > 0.0 || gap > WORD_GAP_EM * g.c.size(),
        };
        if new_word {
            words.push(Vec::new());
        }
        words.last_mut().expect("a word").push(g.c.clone());
        right_edge = right_edge.max(g.c.rect.right);
    }
    let words: Vec<Word> = words.into_iter().map(Word::from_chars).collect();
    let rect = words
        .iter()
        .map(|w| w.rect)
        .reduce(|a, b| a.union(&b))
        .unwrap_or_default();
    Some(TextLine {
        words,
        rect,
        font_size: dominant_size(m.iter().map(|g| g.c.size())),
    })
}

/// The most common size, to the nearest half point.
pub(crate) fn dominant_size(sizes: impl Iterator<Item = f32>) -> f32 {
    let mut counts: Vec<(i32, usize)> = Vec::new();
    for s in sizes {
        let key = (s * 2.0).round() as i32;
        match counts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => counts.push((key, 1)),
        }
    }
    counts
        .into_iter()
        .max_by_key(|&(k, n)| (n, -k))
        .map_or(0.0, |(k, _)| k as f32 / 2.0)
}

/// The text of `chars` whose centers lie inside `rect`, in reading order,
/// one line per `\n`.
pub fn text_in_rect(chars: &[CharBox], rect: Rect) -> String {
    let rect = rect.normalized();
    let inside: Vec<CharBox> = chars
        .iter()
        .filter(|c| {
            let (x, y) = c.rect.center();
            rect.contains(x, y)
        })
        .cloned()
        .collect();
    join_lines(&group_lines(&inside))
}

/// Lines as plain text, one per `\n`.
pub fn join_lines(lines: &[TextLine]) -> String {
    lines
        .iter()
        .map(TextLine::text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Find `needle` in `lines` (whitespace in it matches one word break or
/// line break). Each hit is a list of rectangles, one per line it touches.
/// Hits do not overlap. shortcut: a word hyphenated across lines is not
/// matched as one word.
pub fn search_lines(lines: &[TextLine], needle: &str, case_sensitive: bool) -> Vec<Vec<Rect>> {
    let fold = |c: char| {
        if case_sensitive {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let needle: Vec<char> = needle
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .map(fold)
        .collect();
    if needle.is_empty() {
        return Vec::new();
    }
    // (folded char, line index and box; None for the spaces between words)
    let mut hay: Vec<(char, Option<(usize, Rect)>)> = Vec::new();
    for (li, line) in lines.iter().enumerate() {
        if li > 0 {
            hay.push((' ', None));
        }
        for (wi, word) in line.words.iter().enumerate() {
            if wi > 0 {
                hay.push((' ', None));
            }
            hay.extend(word.chars.iter().map(|c| (fold(c.ch), Some((li, c.rect)))));
        }
    }
    let mut hits = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()]
            .iter()
            .map(|h| h.0)
            .eq(needle.iter().copied())
        {
            let mut rects: Vec<(usize, Rect)> = Vec::new();
            for (li, r) in hay[i..i + needle.len()].iter().filter_map(|h| h.1) {
                match rects.last_mut() {
                    Some((l, acc)) if *l == li => *acc = acc.union(&r),
                    _ => rects.push((li, r)),
                }
            }
            hits.push(rects.into_iter().map(|(_, r)| r).collect());
            i += needle.len();
        } else {
            i += 1;
        }
    }
    hits
}

// ---------------------------------------------------------------------------
// PDFium
// ---------------------------------------------------------------------------

fn weight_value(w: PdfFontWeight) -> u32 {
    match w {
        PdfFontWeight::Weight100 => 100,
        PdfFontWeight::Weight200 => 200,
        PdfFontWeight::Weight300 => 300,
        PdfFontWeight::Weight400Normal => 400,
        PdfFontWeight::Weight500 => 500,
        PdfFontWeight::Weight600 => 600,
        PdfFontWeight::Weight700Bold => 700,
        PdfFontWeight::Weight800 => 800,
        PdfFontWeight::Weight900 => 900,
        PdfFontWeight::Custom(n) => n,
    }
}

impl Document {
    /// Every character of the page in PDFium's order, with its box, font and
    /// style. Line-break control characters are left out; spaces are kept
    /// when they have a box.
    pub fn chars(&self, page: usize) -> Result<Vec<CharBox>> {
        let page = self.page(page)?;
        let text = page.text()?;
        let mut out = Vec::new();
        for c in text.chars().iter() {
            let Some(ch) = c.unicode_char() else { continue };
            // PDFium reports a hyphen that ends a line as U+0002.
            let ch = if ch == '\u{2}' { '-' } else { ch };
            if ch.is_control() {
                continue;
            }
            let Ok(bounds) = c.loose_bounds().or_else(|_| c.tight_bounds()) else {
                continue;
            };
            let rect = Rect::from_pdf(bounds);
            if ch.is_whitespace() && (rect.width() <= 0.0 || rect.height() <= 0.0) {
                continue;
            }
            let font_name = c.font_name();
            let weight = c.font_weight().map(weight_value);
            let lower = font_name.to_lowercase();
            let bold = weight.is_some_and(|w| w >= 600)
                || ["bold", "black", "heavy"].iter().any(|k| lower.contains(k));
            let italic =
                c.font_is_italic() || ["italic", "oblique"].iter().any(|k| lower.contains(k));
            out.push(CharBox {
                ch,
                rect,
                font_size: c.scaled_font_size().value,
                font_name,
                weight,
                bold,
                italic,
            });
        }
        Ok(out)
    }

    /// The page's text as lines in reading order.
    pub fn lines(&self, page: usize) -> Result<Vec<TextLine>> {
        Ok(group_lines(&self.chars(page)?))
    }

    /// The page's text in reading order, one line per `\n`.
    pub fn plain_text(&self, page: usize) -> Result<String> {
        Ok(join_lines(&self.lines(page)?))
    }

    /// The text of the characters whose centers lie inside `rect` (page
    /// space), in reading order. For text selection.
    pub fn text_in_rect(&self, page: usize, rect: Rect) -> Result<String> {
        Ok(text_in_rect(&self.chars(page)?, rect))
    }

    /// Find `needle` on the page. Each hit is a list of rectangles, one per
    /// line it touches, in reading order.
    pub fn search(
        &self,
        page: usize,
        needle: &str,
        case_sensitive: bool,
    ) -> Result<Vec<Vec<Rect>>> {
        Ok(search_lines(&self.lines(page)?, needle, case_sensitive))
    }
}

/// Synthetic characters for tests.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    /// `text` laid out from `x` with its box spanning `y_bottom` up one em,
    /// each glyph half an em wide, spaces included.
    pub fn run(text: &str, x: f32, y_bottom: f32, size: f32, bold: bool) -> Vec<CharBox> {
        text.chars()
            .enumerate()
            .map(|(i, ch)| {
                let left = x + i as f32 * size * 0.5;
                CharBox {
                    ch,
                    rect: Rect::new(left, y_bottom, left + size * 0.5, y_bottom + size),
                    font_size: size,
                    font_name: if bold { "Test-Bold" } else { "Test" }.into(),
                    weight: Some(if bold { 700 } else { 400 }),
                    bold,
                    italic: false,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::run;
    use super::*;

    fn texts(lines: &[TextLine]) -> Vec<String> {
        lines.iter().map(TextLine::text).collect()
    }

    #[test]
    fn lines_run_top_to_bottom_whatever_the_input_order() {
        let mut chars = run("second line", 72.0, 680.0, 12.0, false);
        chars.extend(run("first line", 72.0, 700.0, 12.0, false));
        let lines = group_lines(&chars);
        assert_eq!(texts(&lines), ["first line", "second line"]);
        assert_eq!(lines[0].font_size, 12.0);
        assert_eq!(lines[0].words.len(), 2);
        assert_eq!(lines[0].words[1].text, "line");
    }

    #[test]
    fn a_wide_gap_without_a_space_char_breaks_the_word() {
        let mut chars = run("ab", 72.0, 700.0, 12.0, false);
        chars.extend(run("cd", 72.0 + 12.0 + 6.0, 700.0, 12.0, false));
        assert_eq!(texts(&group_lines(&chars)), ["ab cd"]);
        let touching = [
            run("ab", 72.0, 700.0, 12.0, false),
            run("cd", 72.0 + 12.0, 700.0, 12.0, false),
        ]
        .concat();
        assert_eq!(texts(&group_lines(&touching)), ["abcd"]);
    }

    #[test]
    fn mixed_sizes_on_one_baseline_stay_on_one_line() {
        let mut chars = run("Big", 72.0, 700.0, 24.0, false);
        // 12 pt text sharing the 24 pt text's baseline sits higher in its box.
        chars.extend(run(" small", 72.0 + 36.0, 700.0 + 6.0, 12.0, false));
        let lines = group_lines(&chars);
        assert_eq!(texts(&lines), ["Big small"]);
    }

    #[test]
    fn two_columns_read_left_then_right() {
        let mut chars = Vec::new();
        for i in 0..6 {
            let y = 700.0 - i as f32 * 14.0;
            chars.extend(run(&format!("left column line {i}"), 72.0, y, 10.0, false));
            chars.extend(run(
                &format!("right column line {i}"),
                330.0,
                y,
                10.0,
                false,
            ));
        }
        let t = texts(&group_lines(&chars));
        assert_eq!(t.len(), 12);
        assert_eq!(t[0], "left column line 0");
        assert_eq!(t[5], "left column line 5");
        assert_eq!(t[6], "right column line 0");
        assert_eq!(t[11], "right column line 5");
    }

    #[test]
    fn a_title_across_the_gutter_comes_first_and_columns_follow() {
        let mut chars = run(
            "A Title That Spans Both Columns Wide",
            72.0,
            740.0,
            18.0,
            true,
        );
        for i in 0..6 {
            let y = 700.0 - i as f32 * 14.0;
            chars.extend(run(&format!("left column line {i}"), 72.0, y, 10.0, false));
            chars.extend(run(
                &format!("right column line {i}"),
                330.0,
                y,
                10.0,
                false,
            ));
        }
        chars.extend(run(
            "Footer across the page bottom ok",
            72.0,
            100.0,
            10.0,
            false,
        ));
        let t = texts(&group_lines(&chars));
        assert_eq!(t[0], "A Title That Spans Both Columns Wide");
        assert_eq!(t[1], "left column line 0");
        assert_eq!(t[6], "left column line 5");
        assert_eq!(t[7], "right column line 0");
        assert_eq!(t.last().unwrap(), "Footer across the page bottom ok");
    }

    #[test]
    fn indented_single_column_text_is_not_split() {
        let mut chars = Vec::new();
        for i in 0..8 {
            let y = 700.0 - i as f32 * 14.0;
            chars.extend(run("- ", 72.0, y, 10.0, false));
            chars.extend(run(
                &format!("item number {i} of the list"),
                100.0,
                y,
                10.0,
                false,
            ));
        }
        let t = texts(&group_lines(&chars));
        assert_eq!(t.len(), 8);
        assert_eq!(t[0], "- item number 0 of the list");
    }

    #[test]
    fn text_in_rect_uses_char_centers_and_orders_lines() {
        let mut chars = run("hello world", 72.0, 700.0, 10.0, false);
        chars.extend(run("second row", 72.0, 686.0, 10.0, false));
        // Covers "world" (x 102..) and, below, only "second"'s first 3 chars.
        let all = text_in_rect(&chars, Rect::new(0.0, 0.0, 612.0, 792.0));
        assert_eq!(all, "hello world\nsecond row");
        let part = text_in_rect(&chars, Rect::new(500.0, 697.0, 100.0, 710.0));
        assert_eq!(part, "world");
        assert_eq!(text_in_rect(&chars, Rect::new(0.0, 0.0, 10.0, 10.0)), "");
    }

    #[test]
    fn search_gives_one_rect_per_line_segment() {
        let mut chars = run("the quick brown", 72.0, 700.0, 10.0, false);
        chars.extend(run("fox jumps over", 72.0, 686.0, 10.0, false));
        let lines = group_lines(&chars);
        let hits = search_lines(&lines, "BROWN fox", false);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].len(), 2, "one rect per line");
        assert_eq!(hits[0][0].bottom, 700.0);
        assert_eq!(hits[0][1].bottom, 686.0);
        assert!(search_lines(&lines, "BROWN fox", true).is_empty());
        assert_eq!(search_lines(&lines, "o", true).len(), 3);
        assert!(search_lines(&lines, "  ", true).is_empty());
    }

    use crate::document::testing::{pdf_with, Item};

    fn sample() -> Document {
        pdf_with(vec![vec![
            Item::text(72.0, 700.0, 24.0, "Title Here").bold(),
            Item::text(72.0, 660.0, 12.0, "hello brave world"),
            Item::text(72.0, 640.0, 12.0, "second line here").italic(),
        ]])
    }

    #[test]
    fn pdfium_chars_carry_boxes_sizes_and_styles() {
        let doc = sample();
        let chars = doc.chars(0).unwrap();
        let t = chars.iter().find(|c| c.ch == 'T').unwrap();
        assert_eq!(t.font_size, 24.0);
        assert!(t.bold && !t.italic, "{t:?}");
        assert!(t.font_name.contains("Helvetica"), "{}", t.font_name);
        assert!((t.rect.left - 72.0).abs() < 1.0, "{:?}", t.rect);
        assert!(t.rect.bottom < 700.0 && t.rect.top > 700.0, "{:?}", t.rect);
        let s = chars.iter().find(|c| c.ch == 's').unwrap();
        assert!(s.italic && !s.bold, "{s:?}");
        assert!(chars.iter().all(|c| !c.ch.is_control()));
    }

    #[test]
    fn pdfium_lines_words_and_plain_text() {
        let doc = sample();
        let lines = doc.lines(0).unwrap();
        assert_eq!(
            texts(&lines),
            ["Title Here", "hello brave world", "second line here"]
        );
        assert_eq!(lines[0].font_size, 24.0);
        assert!(lines[0].bold() && !lines[1].bold());
        assert_eq!(lines[1].words.len(), 3);
        assert_eq!(
            doc.plain_text(0).unwrap(),
            "Title Here\nhello brave world\nsecond line here"
        );
        assert!(matches!(doc.lines(5), Err(crate::Error::NoSuchPage { .. })));
    }

    #[test]
    fn pdfium_selection_and_search() {
        let doc = sample();
        let lines = doc.lines(0).unwrap();
        let brave = lines[1].words[1].rect;
        assert_eq!(doc.text_in_rect(0, brave).unwrap(), "brave");
        let mut drag = lines[1].rect.union(&lines[2].rect);
        std::mem::swap(&mut drag.left, &mut drag.right);
        assert_eq!(
            doc.text_in_rect(0, drag).unwrap(),
            "hello brave world\nsecond line here"
        );
        let hits = doc.search(0, "Brave", false).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].len(), 1);
        let r = hits[0][0];
        assert!((r.left - brave.left).abs() < 0.5 && (r.right - brave.right).abs() < 0.5);
        assert!(doc.search(0, "Brave", true).unwrap().is_empty());
        assert_eq!(doc.search(0, "line", true).unwrap().len(), 1);
        let across = doc.search(0, "world second", true).unwrap();
        assert_eq!(across[0].len(), 2, "a hit over a line break has two rects");
    }

    #[test]
    fn dominant_size_picks_the_most_common() {
        assert_eq!(dominant_size([12.0, 12.1, 24.0].into_iter()), 12.0);
        assert_eq!(dominant_size(std::iter::empty()), 0.0);
    }
}
