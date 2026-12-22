// SPDX-License-Identifier: AGPL-3.0-or-later
//! Table detection on a page.
//!
//! Three kinds of table are found, in this order:
//!
//! 1. **Ruled grids.** Thin lines and rectangle edges drawn as paths are
//!    collected as horizontal and vertical rules. Rules that touch form a
//!    component; a component with at least three distinct x positions and
//!    three distinct y positions (two columns and two rows) is a grid. Words
//!    go to the cell their center is in. A vertical rule that is missing
//!    across a row merges the cells on both sides of it for that row.
//! 2. **Horizontal rules only** (booktabs style). At least three horizontal
//!    rules of the same extent form a region; columns come from the text
//!    between them, as for borderless tables.
//! 3. **Borderless tables.** Text rows are split into segments at gaps of
//!    [`COL_GAP_EM`] ems or more. A run of at least [`MIN_BORDERLESS_ROWS`]
//!    adjacent rows with two or more segments each is a table when the
//!    segments line up in the same two or more columns.
//!
//! Borderless detection is deliberately strict, since turning prose into a
//! table is worse than missing a table. A run is rejected when any of these
//! holds:
//! - a column gap is narrower than [`COL_GAP_EM`] ems, or two segments of
//!   one row fall in the same column;
//! - a column has text in fewer than two rows;
//! - cells hold more than [`MAX_AVG_WORDS`] words on average (two-column
//!   body text has 6 to 10 words per line half);
//! - every cell of the first column is a list marker (`•`, `-`, `3.`).
//!
//! shortcut: nested tables, rotated pages, and cells merged vertically are
//! not understood; a table drawn only with filled (unstroked) rectangles is
//! found only if its text lines up as a borderless table. Cell text that
//! wraps in a borderless table is joined to the row above only when the
//! wrapped line sits closer than 0.8 of the usual row pitch.

use crate::markdown::escape;
use crate::text::{dominant_size, group_lines, CharBox};
use crate::{Document, Rect, Result};
use pdfium_render::prelude::*;

/// Rules and rectangles up to this many points thick are lines.
const THIN: f32 = 3.0;
/// Rules shorter than this many points are ignored (ticks, bullets).
const MIN_RULE: f32 = 8.0;
/// Positions this close (points) are the same grid line, and rules this
/// close touch.
const SNAP: f32 = 2.0;
/// Horizontal rules whose ends differ by less than this belong together.
const EXTENT_TOL: f32 = 4.0;
/// A gap between segments of a row at least this many ems wide separates
/// columns. Inter-word gaps are about 0.3 em.
pub(crate) const COL_GAP_EM: f32 = 1.0;
/// Fewer adjacent multi-segment rows than this are never a borderless table.
pub(crate) const MIN_BORDERLESS_ROWS: usize = 3;
/// Rows of a rule-bounded table may be as few as this.
const MIN_RULED_ROWS: usize = 2;
/// Cells with more words than this on average mean running text.
pub(crate) const MAX_AVG_WORDS: f32 = 4.0;
/// Rows further apart than this many ems (center to center) are not adjacent.
const MAX_PITCH_EM: f32 = 2.2;
/// A word break needs a gap this many ems wide.
const WORD_GAP_EM: f32 = 0.2;
/// Characters whose centers differ by less than this many ems share a row.
const SAME_ROW_EM: f32 = 0.5;

/// A table: its box on the page and its cells, row by row. Every row has
/// the same number of cells; empty cells are empty strings. The first row
/// is the header.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub rect: Rect,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    /// A GitHub-flavoured Markdown table. `|` and Markdown characters in
    /// cells are escaped.
    pub fn to_markdown(&self) -> String {
        rows_to_markdown(&self.rows)
    }
}

/// Rows as a Markdown pipe table whose header is the first row.
pub(crate) fn rows_to_markdown(rows: &[Vec<String>]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return String::new();
    }
    let line = |row: &[String]| {
        let cells: Vec<String> = (0..cols)
            .map(|i| {
                let text = row.get(i).map_or("", String::as_str);
                escape(text).replace('|', "\\|")
            })
            .collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut out = vec![line(&rows[0])];
    out.push(format!("|{}|", vec![" --- "; cols].join("|")));
    out.extend(rows[1..].iter().map(|r| line(r)));
    out.join("\n")
}

/// A horizontal or vertical rule: `pos` is y for a horizontal rule and x
/// for a vertical one; `from..to` is its extent along the other axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Rule {
    pub pos: f32,
    pub from: f32,
    pub to: f32,
}

impl Document {
    /// The tables on a page, top to bottom.
    pub fn tables(&self, page: usize) -> Result<Vec<Table>> {
        let chars = self.chars(page)?;
        let (hs, vs) = self.page_rules(page)?;
        Ok(detect(&chars, &hs, &vs))
    }

    /// The horizontal and vertical rules drawn on a page: thin paths, and
    /// the axis-aligned edges of stroked paths.
    /// shortcut: paths inside form XObjects are not found.
    fn page_rules(&self, page: usize) -> Result<(Vec<Rule>, Vec<Rule>)> {
        let page = self.page(page)?;
        let (mut hs, mut vs) = (Vec::new(), Vec::new());
        for object in page.objects().iter() {
            let Some(path) = object.as_path_object() else {
                continue;
            };
            let Ok(b) = object.bounds() else { continue };
            let (l, bot, r, t) = (
                b.left().value,
                b.bottom().value,
                b.right().value,
                b.top().value,
            );
            let (w, h) = (r - l, t - bot);
            if h <= THIN && w >= MIN_RULE {
                let y = (bot + t) / 2.0;
                hs.push(Rule {
                    pos: y,
                    from: l,
                    to: r,
                });
            } else if w <= THIN && h >= MIN_RULE {
                let x = (l + r) / 2.0;
                vs.push(Rule {
                    pos: x,
                    from: bot,
                    to: t,
                });
            } else if path.is_stroked().unwrap_or(false) {
                let segments = match path.matrix() {
                    Ok(m) => path.segments().transform(m),
                    Err(_) => path.segments(),
                };
                walk_edges(&segments, &mut hs, &mut vs);
            }
        }
        Ok((hs, vs))
    }
}

/// Add the axis-aligned straight edges of a path to `hs` and `vs`.
fn walk_edges(segments: &PdfPagePathObjectSegments, hs: &mut Vec<Rule>, vs: &mut Vec<Rule>) {
    let mut start = (0.0f32, 0.0f32);
    let mut cur = start;
    let mut edge = |a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
        if dy <= 0.5 && dx >= MIN_RULE {
            hs.push(Rule {
                pos: (a.1 + b.1) / 2.0,
                from: a.0.min(b.0),
                to: a.0.max(b.0),
            });
        } else if dx <= 0.5 && dy >= MIN_RULE {
            vs.push(Rule {
                pos: (a.0 + b.0) / 2.0,
                from: a.1.min(b.1),
                to: a.1.max(b.1),
            });
        }
    };
    for i in 0..segments.len() {
        let Ok(seg) = segments.get(i) else { continue };
        let (x, y) = seg.point();
        let p = (x.value, y.value);
        match seg.segment_type() {
            PdfPathSegmentType::MoveTo => start = p,
            PdfPathSegmentType::LineTo => edge(cur, p),
            _ => {}
        }
        if seg.is_close() {
            edge(p, start);
            cur = start;
        } else {
            cur = p;
        }
    }
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

/// Tables from characters and rules, top to bottom. Pure, so tests can feed
/// it synthetic data.
pub(crate) fn detect(chars: &[CharBox], hs: &[Rule], vs: &[Rule]) -> Vec<Table> {
    let mut found: Vec<Table> = Vec::new();
    let mut in_grid = vec![false; hs.len()];

    for (hi, vi) in components(hs, vs) {
        if hi.is_empty() || vi.is_empty() {
            continue;
        }
        let xs = cluster(vi.iter().map(|&i| vs[i].pos).collect(), SNAP);
        let mut ys = cluster(hi.iter().map(|&i| hs[i].pos).collect(), SNAP);
        if xs.len() < 3 || ys.len() < 3 {
            continue;
        }
        ys.reverse();
        let verticals: Vec<Rule> = vi.iter().map(|&i| vs[i]).collect();
        if let Some(t) = grid_table(chars, &xs, &ys, &verticals) {
            for &i in &hi {
                in_grid[i] = true;
            }
            found.push(t);
        }
    }

    // Horizontal rules of one extent, three or more: a table drawn with
    // rules between header and body only.
    let mut groups: Vec<Vec<Rule>> = Vec::new();
    for h in hs
        .iter()
        .enumerate()
        .filter(|(i, _)| !in_grid[*i])
        .map(|(_, h)| h)
    {
        match groups.iter_mut().find(|g| {
            (g[0].from - h.from).abs() <= EXTENT_TOL && (g[0].to - h.to).abs() <= EXTENT_TOL
        }) {
            Some(g) => g.push(*h),
            None => groups.push(vec![*h]),
        }
    }
    for g in groups {
        if cluster(g.iter().map(|r| r.pos).collect(), SNAP).len() < 3 {
            continue;
        }
        let region = Rect::new(
            g.iter().map(|r| r.from).fold(f32::INFINITY, f32::min),
            g.iter().map(|r| r.pos).fold(f32::INFINITY, f32::min),
            g.iter().map(|r| r.to).fold(f32::NEG_INFINITY, f32::max),
            g.iter().map(|r| r.pos).fold(f32::NEG_INFINITY, f32::max),
        );
        if found.iter().any(|t| t.rect.intersects(&region)) {
            continue;
        }
        let inside: Vec<CharBox> = chars
            .iter()
            .filter(|c| {
                let (x, y) = c.rect.center();
                region.contains(x, y)
            })
            .cloned()
            .collect();
        found.extend(rows_to_tables(&rows_of(&inside), MIN_RULED_ROWS));
    }

    // Everything else: borderless tables.
    let rest: Vec<CharBox> = chars
        .iter()
        .filter(|c| {
            let (x, y) = c.rect.center();
            !found.iter().any(|t| t.rect.contains(x, y))
        })
        .cloned()
        .collect();
    found.extend(rows_to_tables(&rows_of(&rest), MIN_BORDERLESS_ROWS));

    found.sort_by(|a, b| b.rect.top.total_cmp(&a.rect.top));
    found
}

/// Sort and merge values closer than `tol`; each group becomes its mean.
/// Ascending.
pub(crate) fn cluster(mut values: Vec<f32>, tol: f32) -> Vec<f32> {
    values.sort_by(f32::total_cmp);
    let mut groups: Vec<Vec<f32>> = Vec::new();
    for v in values {
        match groups.last_mut() {
            Some(g) if v - g[g.len() - 1] <= tol => g.push(v),
            _ => groups.push(vec![v]),
        }
    }
    groups
        .into_iter()
        .map(|g| g.iter().sum::<f32>() / g.len() as f32)
        .collect()
}

/// Connected groups of rules that touch: the indices of the horizontal and
/// of the vertical rules in each.
pub(crate) fn components(hs: &[Rule], vs: &[Rule]) -> Vec<(Vec<usize>, Vec<usize>)> {
    let n = hs.len();
    let mut parent: Vec<usize> = (0..n + vs.len()).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for (i, h) in hs.iter().enumerate() {
        for (j, v) in vs.iter().enumerate() {
            let touch = v.pos >= h.from - SNAP
                && v.pos <= h.to + SNAP
                && h.pos >= v.from - SNAP
                && h.pos <= v.to + SNAP;
            if touch {
                let (a, b) = (find(&mut parent, i), find(&mut parent, n + j));
                parent[a] = b;
            }
        }
    }
    let mut map: Vec<(usize, Vec<usize>, Vec<usize>)> = Vec::new();
    for k in 0..n + vs.len() {
        let root = find(&mut parent, k);
        let at = match map.iter().position(|(r, _, _)| *r == root) {
            Some(p) => p,
            None => {
                map.push((root, Vec::new(), Vec::new()));
                map.len() - 1
            }
        };
        if k < n {
            map[at].1.push(k);
        } else {
            map[at].2.push(k - n);
        }
    }
    map.into_iter().map(|(_, h, v)| (h, v)).collect()
}

/// A table from grid lines: `xs` ascending, `ys` descending (top first).
fn grid_table(chars: &[CharBox], xs: &[f32], ys: &[f32], verticals: &[Rule]) -> Option<Table> {
    let rect = Rect::new(xs[0], ys[ys.len() - 1], xs[xs.len() - 1], ys[0]);
    let inside: Vec<&CharBox> = chars
        .iter()
        .filter(|c| {
            let (x, y) = c.rect.center();
            rect.contains(x, y)
        })
        .collect();
    let ncols = xs.len() - 1;
    let mut rows: Vec<Vec<String>> = Vec::new();
    for band in ys.windows(2) {
        let mid = (band[0] + band[1]) / 2.0;
        // The vertical rule at xs[k] separates cells in this row only when
        // it crosses the row.
        let present = |k: usize| {
            k == 0
                || k == ncols
                || verticals.iter().any(|v| {
                    (v.pos - xs[k]).abs() <= SNAP && v.from - SNAP <= mid && v.to + SNAP >= mid
                })
        };
        let mut row = vec![String::new(); ncols];
        let mut start = 0;
        for k in 1..=ncols {
            if !present(k) {
                continue;
            }
            let cell: Vec<CharBox> = inside
                .iter()
                .filter(|c| {
                    let (x, y) = c.rect.center();
                    x >= xs[start] && x <= xs[k] && y <= band[0] && y >= band[1]
                })
                .map(|&c| c.clone())
                .collect();
            row[start] = cell_text(&cell);
            start = k;
        }
        rows.push(row);
    }
    tidy(rect, rows)
}

/// The cell's lines joined by spaces.
fn cell_text(chars: &[CharBox]) -> String {
    group_lines(chars)
        .iter()
        .map(|l| l.text())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Drop empty rows and columns; a table needs two rows and two columns left.
fn tidy(rect: Rect, mut rows: Vec<Vec<String>>) -> Option<Table> {
    rows.retain(|r| r.iter().any(|c| !c.is_empty()));
    let cols = rows.iter().map(Vec::len).max()?;
    let keep: Vec<usize> = (0..cols)
        .filter(|&c| rows.iter().any(|r| r.get(c).is_some_and(|s| !s.is_empty())))
        .collect();
    if rows.len() < 2 || keep.len() < 2 {
        return None;
    }
    let rows = rows
        .iter()
        .map(|r| {
            keep.iter()
                .map(|&c| r.get(c).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    Some(Table { rect, rows })
}

// ---------------------------------------------------------------------------
// Borderless tables from text rows
// ---------------------------------------------------------------------------

/// A run of words with no column-sized gap inside.
struct Seg {
    x0: f32,
    x1: f32,
    words: usize,
    text: String,
}

struct Row {
    cy: f32,
    size: f32,
    rect: Rect,
    segs: Vec<Seg>,
}

fn char_size(c: &CharBox) -> f32 {
    if c.font_size > 0.0 {
        c.font_size
    } else {
        c.rect.height().max(1.0)
    }
}

/// Text rows, top first, each cut into segments. Whitespace characters are
/// ignored; gaps are measured from the boxes.
fn rows_of(chars: &[CharBox]) -> Vec<Row> {
    let mut cs: Vec<&CharBox> = chars.iter().filter(|c| !c.ch.is_whitespace()).collect();
    cs.sort_by(|a, b| b.rect.center().1.total_cmp(&a.rect.center().1));
    let mut groups: Vec<(f32, Vec<&CharBox>)> = Vec::new();
    for c in cs {
        let y = c.rect.center().1;
        match groups.last_mut() {
            Some((sum, m)) if (*sum / m.len() as f32 - y).abs() <= SAME_ROW_EM * char_size(c) => {
                *sum += y;
                m.push(c);
            }
            _ => groups.push((y, vec![c])),
        }
    }
    groups
        .into_iter()
        .map(|(sum, mut m)| {
            m.sort_by(|a, b| a.rect.left.total_cmp(&b.rect.left));
            let size = dominant_size(m.iter().map(|c| char_size(c)));
            let mut segs: Vec<Seg> = Vec::new();
            let mut right = f32::NEG_INFINITY;
            for c in &m {
                let gap = c.rect.left - right;
                let new_seg = segs.is_empty() || gap >= COL_GAP_EM * size;
                if new_seg {
                    segs.push(Seg {
                        x0: c.rect.left,
                        x1: c.rect.right,
                        words: 1,
                        text: String::new(),
                    });
                } else if gap > WORD_GAP_EM * size {
                    let s = segs.last_mut().expect("a segment");
                    s.words += 1;
                    s.text.push(' ');
                }
                let s = segs.last_mut().expect("a segment");
                s.text.push(c.ch);
                s.x1 = s.x1.max(c.rect.right);
                right = right.max(c.rect.right);
            }
            let rect = m
                .iter()
                .map(|c| c.rect)
                .reduce(|a, b| a.union(&b))
                .unwrap_or_default();
            Row {
                cy: sum / m.len() as f32,
                size,
                rect,
                segs,
            }
        })
        .collect()
}

/// Tables from adjacent runs of rows.
fn rows_to_tables(rows: &[Row], min_multi: usize) -> Vec<Table> {
    let mut out = Vec::new();
    let mut run: Vec<&Row> = Vec::new();
    for r in rows {
        let adjacent = run.last().map_or(true, |p| {
            let big = p.size.max(r.size);
            p.cy - r.cy <= MAX_PITCH_EM * big && (p.size - r.size).abs() <= 0.2 * big
        });
        if !adjacent {
            accept(&run, min_multi, &mut out);
            run.clear();
        }
        // A run starts with a multi-segment row.
        if r.segs.len() >= 2 || !run.is_empty() {
            run.push(r);
        }
    }
    accept(&run, min_multi, &mut out);
    out
}

/// Check a run of rows and, when it is a table, add it to `out`. A
/// single-segment row that does not sit inside one column splits the run.
fn accept(run: &[&Row], min_multi: usize, out: &mut Vec<Table>) {
    let multi_at = |r: &&Row| r.segs.len() >= 2;
    let (Some(a), Some(b)) = (
        run.iter().position(multi_at),
        run.iter().rposition(multi_at),
    ) else {
        return;
    };
    let run = &run[a..=b];
    let multi: Vec<&Row> = run.iter().copied().filter(|r| r.segs.len() >= 2).collect();
    if multi.len() < min_multi {
        return;
    }
    let gap = COL_GAP_EM * multi.iter().map(|r| r.size).fold(0.0, f32::max);
    let cols = columns(&multi, gap);
    if cols.len() < 2 {
        return;
    }
    let col_of = |s: &Seg| cols.iter().position(|c| s.x0 < c.1 && s.x1 > c.0);
    for (i, r) in run.iter().enumerate() {
        if r.segs.len() == 1 {
            let n = cols
                .iter()
                .filter(|c| r.segs[0].x0 < c.1 && r.segs[0].x1 > c.0)
                .count();
            if n != 1 {
                accept(&run[..i], min_multi, out);
                accept(&run[i + 1..], min_multi, out);
                return;
            }
        }
    }
    // One segment per column in every multi-segment row.
    for r in &multi {
        let mut seen = vec![false; cols.len()];
        for s in &r.segs {
            let Some(c) = col_of(s) else { return };
            if std::mem::replace(&mut seen[c], true) {
                return;
            }
        }
    }
    // Every column has text in at least two rows.
    for c in 0..cols.len() {
        let n = multi
            .iter()
            .filter(|r| r.segs.iter().any(|s| col_of(s) == Some(c)))
            .count();
        if n < 2 {
            return;
        }
    }
    let segs: Vec<&Seg> = multi.iter().flat_map(|r| r.segs.iter()).collect();
    let avg = segs.iter().map(|s| s.words).sum::<usize>() as f32 / segs.len() as f32;
    if avg > MAX_AVG_WORDS {
        return;
    }
    if multi
        .iter()
        .all(|r| r.segs.first().is_some_and(|s| is_marker(&s.text)))
    {
        return;
    }

    let mut pitches: Vec<f32> = run
        .windows(2)
        .filter(|w| w[0].segs.len() >= 2 && w[1].segs.len() >= 2)
        .map(|w| w[0].cy - w[1].cy)
        .collect();
    pitches.sort_by(f32::total_cmp);
    let typical = pitches.get(pitches.len() / 2).copied().unwrap_or(0.0);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut rect = run[0].rect;
    for (i, r) in run.iter().enumerate() {
        rect = rect.union(&r.rect);
        let mut cells = vec![String::new(); cols.len()];
        for s in &r.segs {
            if let Some(c) = col_of(s) {
                cells[c] = s.text.clone();
            }
        }
        let wrapped = i > 0 && r.segs.len() == 1 && run[i - 1].cy - r.cy <= 0.8 * typical;
        match rows.last_mut() {
            Some(prev) if wrapped => {
                for (p, c) in prev.iter_mut().zip(cells) {
                    if !c.is_empty() {
                        if !p.is_empty() {
                            p.push(' ');
                        }
                        p.push_str(&c);
                    }
                }
            }
            _ => rows.push(cells),
        }
    }
    out.extend(tidy(rect, rows));
}

/// Column intervals: the segments' x-ranges merged wherever the gap between
/// them is narrower than `min_gap`. Left to right.
fn columns(rows: &[&Row], min_gap: f32) -> Vec<(f32, f32)> {
    let mut spans: Vec<(f32, f32)> = rows
        .iter()
        .flat_map(|r| r.segs.iter().map(|s| (s.x0, s.x1)))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cols: Vec<(f32, f32)> = Vec::new();
    for (a, b) in spans {
        match cols.last_mut() {
            Some(c) if a - c.1 < min_gap => c.1 = c.1.max(b),
            _ => cols.push((a, b)),
        }
    }
    cols
}

/// A bullet or a list number such as `3.` or `2)`.
fn is_marker(text: &str) -> bool {
    let t = text.trim();
    let mut chars = t.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => matches!(
            c,
            '•' | '●' | '◦' | '▪' | '‣' | '·' | '○' | '-' | '–' | '—' | '*'
        ),
        _ => {
            let digits = t.trim_end_matches(['.', ')']);
            t.len() - digits.len() == 1
                && (1..=3).contains(&digits.len())
                && digits.chars().all(|c| c.is_ascii_digit())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::{pdf_with, Item};
    use crate::text::fixtures::run;

    fn txt(spec: &[(&str, f32, f32)]) -> Vec<CharBox> {
        spec.iter()
            .flat_map(|&(t, x, y)| run(t, x, y, 10.0, false))
            .collect()
    }

    fn h(y: f32, from: f32, to: f32) -> Rule {
        Rule { pos: y, from, to }
    }

    #[test]
    fn clustering_merges_close_values_and_keeps_far_ones() {
        assert_eq!(
            cluster(vec![100.0, 101.0, 50.0, 200.5, 200.0], 2.0),
            vec![50.0, 100.5, 200.25]
        );
        assert!(cluster(vec![], 2.0).is_empty());
    }

    #[test]
    fn rules_that_touch_form_one_component() {
        let hs = [
            h(100.0, 0.0, 100.0),
            h(50.0, 0.0, 100.0),
            h(500.0, 0.0, 100.0),
        ];
        let vs = [h(0.0, 50.0, 100.0), h(100.0, 49.0, 101.0)];
        let comps = components(&hs, &vs);
        let big = comps.iter().find(|(h, _)| h.contains(&0)).unwrap();
        assert_eq!(big.0, vec![0, 1]);
        assert_eq!(big.1, vec![0, 1]);
        assert!(comps.iter().any(|(h, v)| *h == vec![2] && v.is_empty()));
    }

    #[test]
    fn a_synthetic_grid_fills_cells_and_merges_across_a_missing_rule() {
        // Columns at x 0..100, 100..200, 200..300; rows y 300..270..240..210.
        let hs: Vec<Rule> = [300.0, 270.0, 240.0, 210.0]
            .iter()
            .map(|&y| h(y, 0.0, 300.0))
            .collect();
        let mut vs: Vec<Rule> = [0.0, 300.0].iter().map(|&x| h(x, 210.0, 300.0)).collect();
        vs.push(h(100.0, 210.0, 300.0));
        // The rule at x=200 is missing in the first row only.
        vs.push(h(200.0, 210.0, 270.0));
        let chars = txt(&[
            ("Wide header", 10.0, 280.0),
            ("a", 10.0, 250.0),
            ("b", 110.0, 250.0),
            ("c", 210.0, 250.0),
            ("d", 10.0, 220.0),
            ("e|f", 110.0, 220.0),
        ]);
        let tables = detect(&chars, &hs, &vs);
        assert_eq!(tables.len(), 1);
        assert_eq!(
            tables[0].rows,
            vec![
                vec!["Wide header", "", ""],
                vec!["a", "b", "c"],
                vec!["d", "e|f", ""],
            ]
        );
        assert_eq!(
            tables[0].to_markdown(),
            "| Wide header |  |  |\n| --- | --- | --- |\n| a | b | c |\n| d | e\\|f |  |"
        );
    }

    #[test]
    fn a_box_with_one_cell_is_not_a_table() {
        let hs = [h(300.0, 0.0, 200.0), h(200.0, 0.0, 200.0)];
        let vs = [h(0.0, 200.0, 300.0), h(200.0, 200.0, 300.0)];
        assert!(detect(&txt(&[("boxed text", 10.0, 250.0)]), &hs, &vs).is_empty());
    }

    #[test]
    fn borderless_rows_in_aligned_columns_are_a_table() {
        let chars = txt(&[
            ("Item", 72.0, 700.0),
            ("Qty", 200.0, 700.0),
            ("Price", 300.0, 700.0),
            ("Apple pie", 72.0, 686.0),
            ("2", 200.0, 686.0),
            ("3.50", 300.0, 686.0),
            ("Tea", 72.0, 672.0),
            ("10", 200.0, 672.0),
            ("1.20", 300.0, 672.0),
        ]);
        let t = detect(&chars, &[], &[]);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].rows[0], vec!["Item", "Qty", "Price"]);
        assert_eq!(t[0].rows[1], vec!["Apple pie", "2", "3.50"]);
        assert_eq!(t[0].rows.len(), 3);
    }

    #[test]
    fn two_rows_are_too_few_and_prose_columns_are_rejected() {
        let two = txt(&[
            ("A", 72.0, 700.0),
            ("B", 200.0, 700.0),
            ("C", 72.0, 686.0),
            ("D", 200.0, 686.0),
        ]);
        assert!(detect(&two, &[], &[]).is_empty());
        let prose: Vec<(&str, f32, f32)> = (0..6)
            .flat_map(|i| {
                let y = 700.0 - 12.0 * i as f32;
                [
                    ("the quick brown fox jumps over", 72.0, y),
                    ("a lazy dog and then runs far", 320.0, y),
                ]
            })
            .collect();
        assert!(detect(&txt(&prose), &[], &[]).is_empty());
    }

    #[test]
    fn a_list_of_markers_and_text_is_not_a_table() {
        let spec: Vec<(&str, f32, f32)> = (0..4)
            .flat_map(|i| {
                let y = 700.0 - 14.0 * i as f32;
                [("•", 72.0, y), ("Short", 100.0, y)]
            })
            .collect();
        assert!(detect(&txt(&spec), &[], &[]).is_empty());
    }

    #[test]
    fn markers() {
        for s in ["•", "-", "3.", "12)"] {
            assert!(is_marker(s), "{s}");
        }
        for s in ["Item", "2024", "1.5", ""] {
            assert!(!is_marker(s), "{s}");
        }
    }

    // --- generated PDFs -----------------------------------------------------

    fn cell_texts(rows: &[(f32, [&str; 3])]) -> Vec<Item> {
        let mut items = Vec::new();
        for (y, cells) in rows {
            for (i, c) in cells.iter().enumerate() {
                items.push(Item::text(80.0 + 150.0 * i as f32, *y, 11.0, c));
            }
        }
        items
    }

    #[test]
    fn a_ruled_3x3_table_is_found_with_its_header() {
        let mut items = vec![Item::text(
            72.0,
            700.0,
            11.0,
            "Intro paragraph above the table.",
        )];
        // Grid: x 72, 222, 372, 522; y 660, 630, 600, 570.
        for y in [660.0, 630.0, 600.0, 570.0] {
            items.push(Item::line(72.0, y, 522.0, y, 1.0));
        }
        for x in [72.0, 222.0, 372.0, 522.0] {
            items.push(Item::line(x, 570.0, x, 660.0, 1.0));
        }
        items.extend(cell_texts(&[
            (640.0, ["Name", "Role", "City"]),
            (610.0, ["Ada", "Engineer", "London"]),
            (580.0, ["Linus", "Maintainer", "Portland"]),
        ]));
        items.push(Item::text(72.0, 540.0, 11.0, "Closing paragraph below."));
        let doc = pdf_with(vec![items]);
        let tables = doc.tables(0).unwrap();
        assert_eq!(tables.len(), 1, "{tables:?}");
        assert_eq!(
            tables[0].rows,
            vec![
                vec!["Name", "Role", "City"],
                vec!["Ada", "Engineer", "London"],
                vec!["Linus", "Maintainer", "Portland"],
            ]
        );
        let r = tables[0].rect;
        assert!(
            (r.left - 72.0).abs() < 2.0 && (r.top - 660.0).abs() < 2.0,
            "{r:?}"
        );
    }

    #[test]
    fn a_stroked_rectangle_grid_is_found() {
        let mut items = Vec::new();
        for (x, y) in [(72.0, 600.0), (222.0, 600.0), (72.0, 570.0), (222.0, 570.0)] {
            items.push(Item::rect(x, y, 150.0, 30.0));
        }
        items.extend([
            Item::text(80.0, 610.0, 11.0, "H1"),
            Item::text(230.0, 610.0, 11.0, "H2"),
            Item::text(80.0, 580.0, 11.0, "x"),
            Item::text(230.0, 580.0, 11.0, "y"),
        ]);
        let tables = pdf_with(vec![items]).tables(0).unwrap();
        assert_eq!(tables.len(), 1, "{tables:?}");
        assert_eq!(tables[0].rows, vec![vec!["H1", "H2"], vec!["x", "y"]]);
    }

    #[test]
    fn a_borderless_table_is_found_and_the_paragraphs_around_it_are_not_part_of_it() {
        let mut items = vec![
            Item::text(
                72.0,
                720.0,
                11.0,
                "A paragraph above the table, long enough to be prose.",
            ),
            Item::text(
                72.0,
                706.0,
                11.0,
                "It continues on a second line of ordinary text.",
            ),
        ];
        items.extend(cell_texts(&[
            (660.0, ["Product", "Units", "Revenue"]),
            (644.0, ["Widgets", "120", "4,800"]),
            (628.0, ["Gadgets", "75", "6,250"]),
            (612.0, ["Gizmos", "30", "900"]),
        ]));
        items.push(Item::text(
            72.0,
            560.0,
            11.0,
            "A closing paragraph under the table.",
        ));
        let tables = pdf_with(vec![items]).tables(0).unwrap();
        assert_eq!(tables.len(), 1, "{tables:?}");
        assert_eq!(tables[0].rows.len(), 4);
        assert_eq!(tables[0].rows[0], vec!["Product", "Units", "Revenue"]);
        assert_eq!(tables[0].rows[3], vec!["Gizmos", "30", "900"]);
    }

    #[test]
    fn two_column_body_text_is_not_a_table() {
        let left = [
            "The committee met on Tuesday to review the",
            "annual budget and found that spending had",
            "grown faster than income over the period",
            "which prompted a long discussion about cuts",
        ];
        let right = [
            "Several members argued for raising fees while",
            "others preferred to postpone the new building",
            "project until the funding picture was clearer",
            "and a vote was finally taken near the end",
        ];
        let mut items = Vec::new();
        for i in 0..4 {
            let y = 700.0 - 14.0 * i as f32;
            items.push(Item::text(72.0, y, 10.0, left[i]));
            items.push(Item::text(320.0, y, 10.0, right[i]));
        }
        assert!(pdf_with(vec![items]).tables(0).unwrap().is_empty());
    }
}
