// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pages to Markdown.
//!
//! Conversion has three steps. Each page's lines (see [`crate::text`]) and
//! images are read; lines that are page numbers or text repeated across the
//! pages in a margin (running headers and footers) are dropped; then the
//! rest is turned into [`Block`]s, which [`render`] writes as Markdown.
//! Keeping blocks as data lets later stages add kinds without changing the
//! line analysis. Tables come from [`crate::tables`]; the lines inside a
//! detected table are left out of the paragraphs.
//!
//! shortcut: a paragraph that runs over a page break stays two paragraphs,
//! and a hyphen at a line end is dropped when the next line starts in lower
//! case, which also joins real compounds split at the hyphen ("well-\nknown").

use crate::tables::{rows_to_markdown, Table};
use crate::text::{dominant_size, TextLine};
use crate::{Document, Rect, Result};
use pdfium_render::prelude::*;
use std::collections::{HashMap, HashSet};

/// Text at least this many times the body size becomes a heading of level
/// 1, 2 and 3 respectively.
const HEADING_RATIOS: [f32; 3] = [1.6, 1.3, 1.12];
/// A gap between lines above this many ems (top to top) starts a new block.
const BLOCK_GAP_EM: f32 = 1.45;
/// A line inside this fraction of the page height from an edge is in a margin.
const MARGIN_FRACTION: f32 = 0.1;
/// Images narrower or shorter than this many points are decoration.
const MIN_IMAGE_POINTS: f32 = 4.0;

/// What to produce.
#[derive(Debug, Clone)]
pub struct MarkdownOptions {
    /// Extract page images and link them as `assets/pageN-imgK.png`.
    pub images: bool,
    /// Detect tables and write them as Markdown tables.
    pub tables: bool,
}

impl Default for MarkdownOptions {
    fn default() -> Self {
        Self {
            images: true,
            tables: true,
        }
    }
}

/// An extracted image, stored in the bundle's `assets/` folder.
#[derive(Debug, Clone)]
pub struct Asset {
    /// File name, such as `page3-img1.png`.
    pub name: String,
    pub png: Vec<u8>,
}

/// The kinds of block a page is made of.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockKind {
    Heading {
        level: u8,
        text: String,
    },
    /// `text` already holds inline Markdown (bold, italic).
    Paragraph {
        text: String,
    },
    ListItem {
        /// The number as written (`3.`) for an ordered list; `None` for bullets.
        ordered: Option<String>,
        depth: usize,
        text: String,
    },
    /// The file name in `assets/`.
    Image {
        name: String,
    },
    /// Cells row by row; the first row is the header.
    Table {
        rows: Vec<Vec<String>>,
    },
}

/// A block and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// Zero-based page.
    pub page: usize,
    /// Top edge of the block's first line or image, in page space.
    pub top: f32,
    pub kind: BlockKind,
}

/// The result of converting pages.
#[derive(Debug, Clone)]
pub struct Markdown {
    pub text: String,
    pub blocks: Vec<Block>,
    pub assets: Vec<Asset>,
}

impl Document {
    /// Convert `pages` (zero-based, in the order given) to Markdown.
    pub fn markdown(&self, pages: &[usize], options: &MarkdownOptions) -> Result<Markdown> {
        let mut data = Vec::new();
        let mut assets = Vec::new();
        for &p in pages {
            let (_, height) = self.page_size(p)?;
            let lines = self.lines(p)?;
            let mut images = Vec::new();
            if options.images {
                for (k, (rect, png)) in self.page_images(p)?.into_iter().enumerate() {
                    let name = format!("page{}-img{}.png", p + 1, k + 1);
                    images.push(PageImage {
                        rect,
                        name: name.clone(),
                    });
                    assets.push(Asset { name, png });
                }
            }
            let tables = if options.tables {
                self.tables(p)?
            } else {
                Vec::new()
            };
            data.push(PageData {
                page: p,
                height,
                lines,
                images,
                tables,
            });
        }
        let blocks = convert(&data);
        Ok(Markdown {
            text: render(&blocks),
            blocks,
            assets,
        })
    }

    /// The images drawn on a page as PNG bytes with their boxes, top to
    /// bottom. shortcut: images inside form XObjects are not found.
    fn page_images(&self, page: usize) -> Result<Vec<(Rect, Vec<u8>)>> {
        let page = self.page(page)?;
        let mut out = Vec::new();
        for object in page.objects().iter() {
            let Some(image) = object.as_image_object() else {
                continue;
            };
            let Ok(bounds) = object.bounds() else {
                continue;
            };
            let rect = Rect::new(
                bounds.left().value,
                bounds.bottom().value,
                bounds.right().value,
                bounds.top().value,
            );
            if rect.width() < MIN_IMAGE_POINTS || rect.height() < MIN_IMAGE_POINTS {
                continue;
            }
            let Ok(img) = image
                .get_raw_image()
                .or_else(|_| image.get_processed_image(self.pdf()))
            else {
                continue;
            };
            let mut png = Vec::new();
            img.to_rgba8()
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
            out.push((rect, png));
        }
        out.sort_by(|a, b| b.0.top.total_cmp(&a.0.top));
        Ok(out)
    }
}

/// What the converter needs to know about a page.
pub(crate) struct PageData {
    pub page: usize,
    pub height: f32,
    pub lines: Vec<TextLine>,
    pub images: Vec<PageImage>,
    pub tables: Vec<Table>,
}

pub(crate) struct PageImage {
    pub rect: Rect,
    pub name: String,
}

/// Blocks for all pages, with running headers, footers and page numbers
/// removed.
pub(crate) fn convert(pages: &[PageData]) -> Vec<Block> {
    let noise = margin_noise(pages);
    let mut blocks = Vec::new();
    for (page, noisy) in pages.iter().zip(&noise) {
        let lines: Vec<&TextLine> = page
            .lines
            .iter()
            .zip(noisy)
            .filter(|(_, &n)| !n)
            .map(|(l, _)| l)
            .collect();
        blocks.extend(page_blocks(
            page.page,
            page.height,
            &lines,
            &page.images,
            &page.tables,
        ));
    }
    blocks
}

// ---------------------------------------------------------------------------
// Headers, footers, page numbers
// ---------------------------------------------------------------------------

fn in_margin(line: &TextLine, height: f32) -> bool {
    line.rect.bottom >= height * (1.0 - MARGIN_FRACTION)
        || line.rect.top <= height * MARGIN_FRACTION
}

/// Lowercase text with each run of digits replaced by `#`, so "Page 3" and
/// "Page 4" are the same running footer.
fn repeat_key(text: &str) -> String {
    let mut key = String::new();
    let mut digits = false;
    for c in text.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            if !digits {
                key.push('#');
            }
            digits = true;
        } else {
            digits = false;
            key.push(c);
        }
    }
    key
}

/// "3", "- 3 -", "Page 3", "page 3 of 10", "3 / 10".
fn is_page_number(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut any_digit = false;
    for tok in lower.split_whitespace() {
        if matches!(tok, "page" | "of" | "/" | "-" | "–" | "—") {
            continue;
        }
        let parts: Vec<&str> = tok.split('/').collect();
        if !parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            return false;
        }
        any_digit = true;
    }
    any_digit
}

/// For each page, which lines are margin noise.
fn margin_noise(pages: &[PageData]) -> Vec<Vec<bool>> {
    let mut seen_on: HashMap<String, usize> = HashMap::new();
    for page in pages {
        let keys: HashSet<String> = page
            .lines
            .iter()
            .filter(|l| in_margin(l, page.height))
            .map(|l| repeat_key(&l.text()))
            .collect();
        for k in keys {
            *seen_on.entry(k).or_default() += 1;
        }
    }
    let repeated = |key: &str| {
        let n = seen_on.get(key).copied().unwrap_or(0);
        n >= 2 && n * 2 >= pages.len()
    };
    pages
        .iter()
        .map(|page| {
            page.lines
                .iter()
                .map(|l| {
                    if !in_margin(l, page.height) {
                        return false;
                    }
                    let text = l.text();
                    is_page_number(&text) || repeated(&repeat_key(&text))
                })
                .collect()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

/// One word with its inline style.
struct Tok {
    text: String,
    bold: bool,
    italic: bool,
    /// Glued to the previous word (a hyphenated line break was removed).
    joined: bool,
}

enum Kind {
    Paragraph,
    Heading(u8),
    Item {
        ordered: Option<String>,
        depth: usize,
    },
}

struct Cur {
    kind: Kind,
    toks: Vec<Tok>,
    top: f32,
    last_top: f32,
    last_size: f32,
}

/// Blocks for one page from its lines (reading order), images and tables.
/// Lines whose center is inside a table are the table's text and are left
/// out.
fn page_blocks(
    page: usize,
    height: f32,
    lines: &[&TextLine],
    images: &[PageImage],
    tables: &[Table],
) -> Vec<Block> {
    let lines: Vec<&TextLine> = lines
        .iter()
        .copied()
        .filter(|l| {
            let (x, y) = l.rect.center();
            !tables.iter().any(|t| t.rect.contains(x, y))
        })
        .collect();
    let lines = &lines[..];
    // The body size is the most common size outside the margins, so a long
    // footer does not pass for body text.
    let sizes = |margins: bool| -> Vec<f32> {
        lines
            .iter()
            .filter(|l| margins || !in_margin(l, height))
            .flat_map(|l| {
                l.words
                    .iter()
                    .flat_map(|w| w.chars.iter().map(|c| c.font_size))
            })
            .collect()
    };
    let mut body_sizes = sizes(false);
    if body_sizes.is_empty() {
        body_sizes = sizes(true);
    }
    let body = dominant_size(body_sizes.into_iter());
    let ratio = |f: fn(&crate::CharBox) -> bool| {
        let (mut yes, mut all) = (0usize, 0usize);
        for c in lines
            .iter()
            .flat_map(|l| l.words.iter().flat_map(|w| w.chars.iter()))
        {
            all += 1;
            yes += usize::from(f(c));
        }
        if all == 0 {
            0.0
        } else {
            yes as f32 / all as f32
        }
    };
    // When nearly everything is bold or italic, marking it says nothing.
    let marks = (ratio(|c| c.bold) < 0.7, ratio(|c| c.italic) < 0.7);

    // Each image goes before the first line whose center is below its own.
    let mut at: Vec<Vec<&PageImage>> = vec![Vec::new(); lines.len() + 1];
    for img in images {
        let y = img.rect.center().1;
        let pos = lines
            .iter()
            .position(|l| l.rect.center().1 < y)
            .unwrap_or(lines.len());
        at[pos].push(img);
    }
    // Each table goes before the first line that starts below its top edge.
    let mut tables_at: Vec<Vec<&Table>> = vec![Vec::new(); lines.len() + 1];
    for t in tables {
        let pos = lines
            .iter()
            .position(|l| l.rect.center().1 < t.rect.top)
            .unwrap_or(lines.len());
        tables_at[pos].push(t);
    }

    let mut b = Builder {
        page,
        body,
        marks,
        blocks: Vec::new(),
        cur: None,
        list_base: None,
    };
    for (i, line) in lines.iter().enumerate() {
        b.images(&at[i]);
        b.tables(&tables_at[i]);
        b.line(line);
    }
    b.images(&at[lines.len()]);
    b.tables(&tables_at[lines.len()]);
    b.flush();
    b.blocks
}

struct Builder {
    page: usize,
    body: f32,
    /// Whether to mark bold and italic.
    marks: (bool, bool),
    blocks: Vec<Block>,
    cur: Option<Cur>,
    /// Left edge of the current list's first item, for nesting depth.
    list_base: Option<f32>,
}

impl Builder {
    fn images(&mut self, images: &[&PageImage]) {
        let mut images = images.to_vec();
        images.sort_by(|a, b| b.rect.top.total_cmp(&a.rect.top));
        for img in images {
            self.flush();
            self.list_base = None;
            self.blocks.push(Block {
                page: self.page,
                top: img.rect.top,
                kind: BlockKind::Image {
                    name: img.name.clone(),
                },
            });
        }
    }

    fn tables(&mut self, tables: &[&Table]) {
        let mut tables = tables.to_vec();
        tables.sort_by(|a, b| b.rect.top.total_cmp(&a.rect.top));
        for t in tables {
            self.flush();
            self.list_base = None;
            self.blocks.push(Block {
                page: self.page,
                top: t.rect.top,
                kind: BlockKind::Table {
                    rows: t.rows.clone(),
                },
            });
        }
    }

    fn line(&mut self, line: &TextLine) {
        let heading = heading_level(line.font_size, self.body);
        let item = if heading.is_none() {
            list_start(line)
        } else {
            None
        };
        let styled = heading.is_none();
        let toks: Vec<Tok> = line
            .words
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                let text = match &item {
                    Some(it) if i < it.skip => return None,
                    Some(it) if i == 0 && it.rest.is_some() => it.rest.clone()?,
                    _ => w.text.clone(),
                };
                Some(Tok {
                    text,
                    bold: styled && self.marks.0 && w.bold(),
                    italic: styled && self.marks.1 && w.italic(),
                    joined: false,
                })
            })
            .collect();
        if toks.is_empty() {
            return;
        }

        let continues = match (&self.cur, heading, &item) {
            (Some(cur), h, it) => {
                let pitch = cur.last_top - line.rect.top;
                let near = pitch > 0.0 && pitch <= BLOCK_GAP_EM * cur.last_size.max(line.font_size);
                near && match cur.kind {
                    Kind::Heading(level) => h == Some(level),
                    Kind::Paragraph | Kind::Item { .. } => h.is_none() && it.is_none(),
                }
            }
            _ => false,
        };
        if continues {
            let cur = self.cur.as_mut().expect("a current block");
            join_hyphenated(&mut cur.toks, toks);
            cur.last_top = line.rect.top;
            cur.last_size = line.font_size;
            return;
        }

        self.flush();
        let kind = match (heading, item) {
            (Some(level), _) => {
                self.list_base = None;
                Kind::Heading(level)
            }
            (None, Some(it)) => {
                let base = *self.list_base.get_or_insert(line.rect.left);
                let depth = ((line.rect.left - base) / (1.5 * self.body.max(1.0)))
                    .round()
                    .max(0.0) as usize;
                Kind::Item {
                    ordered: it.ordered,
                    depth,
                }
            }
            (None, None) => {
                self.list_base = None;
                Kind::Paragraph
            }
        };
        self.cur = Some(Cur {
            kind,
            toks,
            top: line.rect.top,
            last_top: line.rect.top,
            last_size: line.font_size,
        });
    }

    fn flush(&mut self) {
        let Some(cur) = self.cur.take() else { return };
        let text = render_tokens(&cur.toks);
        if text.is_empty() {
            return;
        }
        let kind = match cur.kind {
            Kind::Heading(level) => BlockKind::Heading { level, text },
            Kind::Paragraph => BlockKind::Paragraph { text },
            Kind::Item { ordered, depth } => BlockKind::ListItem {
                ordered,
                depth,
                text,
            },
        };
        self.blocks.push(Block {
            page: self.page,
            top: cur.top,
            kind,
        });
    }
}

fn heading_level(size: f32, body: f32) -> Option<u8> {
    if body <= 0.0 {
        return None;
    }
    let r = size / body;
    HEADING_RATIOS
        .iter()
        .position(|&min| r >= min)
        .map(|i| i as u8 + 1)
}

struct ListStart {
    ordered: Option<String>,
    /// Words of the line that are the marker itself.
    skip: usize,
    /// The first word without a bullet glued to it.
    rest: Option<String>,
}

const BULLETS: [char; 12] = ['•', '●', '◦', '▪', '‣', '·', '○', '■', '□', '-', '–', '—'];

/// Whether the line starts a list item: a bullet or a number such as `3.`
/// or `3)`, followed by text.
fn list_start(line: &TextLine) -> Option<ListStart> {
    let first = line.words.first()?;
    let mut chars = first.text.chars();
    let c = chars.next()?;
    let single = chars.next().is_none();
    if line.words.len() >= 2 && (single && (BULLETS.contains(&c) || c == '*')) {
        return Some(ListStart {
            ordered: None,
            skip: 1,
            rest: None,
        });
    }
    // A bullet glyph glued to its text ("•Item"); a hyphen is too ambiguous.
    if !single && matches!(c, '•' | '●' | '◦' | '▪' | '‣' | '○') {
        return Some(ListStart {
            ordered: None,
            skip: 0,
            rest: Some(first.text[c.len_utf8()..].to_string()),
        });
    }
    let digits = first.text.trim_end_matches(['.', ')']);
    if line.words.len() >= 2
        && digits.len() < first.text.len()
        && first.text.len() - digits.len() == 1
        && (1..=3).contains(&digits.len())
        && digits.chars().all(|c| c.is_ascii_digit())
    {
        return Some(ListStart {
            ordered: Some(format!("{digits}.")),
            skip: 1,
            rest: None,
        });
    }
    None
}

/// Append the next line's words. A line that ended in a hyphen after a
/// letter, followed by a word in lower case, is one word split in two.
fn join_hyphenated(toks: &mut Vec<Tok>, mut next: Vec<Tok>) {
    if let (Some(last), Some(first)) = (toks.last_mut(), next.first_mut()) {
        let mut rev = last.text.chars().rev();
        let hyphen = matches!(rev.next(), Some('-' | '\u{ad}'));
        let letter_before = rev.next().is_some_and(char::is_alphabetic);
        if hyphen && letter_before && first.text.chars().next().is_some_and(char::is_lowercase) {
            last.text.pop();
            first.joined = true;
        }
    }
    toks.append(&mut next);
}

/// Words as inline Markdown: runs of one style are wrapped in `**`, `*` or
/// `***`.
fn render_tokens(toks: &[Tok]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < toks.len() {
        let (bold, italic) = (toks[i].bold, toks[i].italic);
        let mut j = i;
        let mut run = String::new();
        while j < toks.len() && toks[j].bold == bold && toks[j].italic == italic {
            if j > i && !toks[j].joined {
                run.push(' ');
            }
            run.push_str(&escape(&toks[j].text));
            j += 1;
        }
        if !out.is_empty() && !toks[i].joined {
            out.push(' ');
        }
        let mark = match (bold, italic) {
            (true, true) => "***",
            (true, false) => "**",
            (false, true) => "*",
            _ => "",
        };
        out.push_str(mark);
        out.push_str(&run);
        out.push_str(mark);
        i = j;
    }
    out
}

pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Blocks as Markdown. List items follow each other on consecutive lines;
/// everything else is separated by a blank line.
pub fn render(blocks: &[Block]) -> String {
    let mut out = String::new();
    // For the previous block: `Some(ordered)` when it was a list item.
    let mut prev_item: Option<bool> = None;
    for block in blocks {
        let (piece, item) = match &block.kind {
            BlockKind::Heading { level, text } => {
                (format!("{} {text}", "#".repeat(usize::from(*level))), None)
            }
            BlockKind::Paragraph { text } => (text.clone(), None),
            BlockKind::ListItem {
                ordered,
                depth,
                text,
            } => (
                format!(
                    "{}{} {text}",
                    "    ".repeat(*depth),
                    ordered.as_deref().unwrap_or("-")
                ),
                Some(ordered.is_some()),
            ),
            BlockKind::Image { name } => (format!("![](assets/{name})"), None),
            BlockKind::Table { rows } => (rows_to_markdown(rows), None),
        };
        if !out.is_empty() {
            // Items of one kind form one list; a different kind starts another.
            out.push_str(if item.is_some() && item == prev_item {
                "\n"
            } else {
                "\n\n"
            });
        }
        out.push_str(&piece);
        prev_item = item;
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::fixtures::run;
    use crate::text::group_lines;

    const PAGE_H: f32 = 792.0;

    /// Lines laid out from `(text, y_bottom, size, bold, x)`.
    fn page(spec: &[(&str, f32, f32, bool, f32)]) -> Vec<TextLine> {
        let chars: Vec<_> = spec
            .iter()
            .flat_map(|&(t, y, size, bold, x)| run(t, x, y, size, bold))
            .collect();
        group_lines(&chars)
    }

    fn data(n: usize, lines: Vec<TextLine>) -> PageData {
        PageData {
            page: n,
            height: PAGE_H,
            lines,
            images: Vec::new(),
            tables: Vec::new(),
        }
    }

    fn md(spec: &[(&str, f32, f32, bool, f32)]) -> String {
        render(&convert(&[data(0, page(spec))]))
    }

    #[test]
    fn headings_come_from_size_relative_to_the_body() {
        let out = md(&[
            ("Big Title", 700.0, 24.0, false, 72.0),
            ("Section", 660.0, 15.0, false, 72.0),
            ("Sub", 630.0, 12.0, false, 72.0),
            (
                "body text one is here and goes on",
                600.0,
                10.0,
                false,
                72.0,
            ),
            (
                "body text two continues the thing",
                586.0,
                10.0,
                false,
                72.0,
            ),
            (
                "body text three finishes it up ok",
                572.0,
                10.0,
                false,
                72.0,
            ),
        ]);
        assert_eq!(
            out,
            "# Big Title\n\n## Section\n\n### Sub\n\n\
             body text one is here and goes on body text two continues the thing \
             body text three finishes it up ok\n"
        );
    }

    #[test]
    fn a_gap_starts_a_new_paragraph_and_bold_runs_are_marked() {
        let out = md(&[
            ("first paragraph line a", 700.0, 10.0, false, 72.0),
            ("first paragraph line b", 688.0, 10.0, false, 72.0),
            ("bold", 660.0, 10.0, true, 72.0),
            (" and plain words here", 660.0, 10.0, false, 72.0 + 20.0),
            ("more normal text for the page", 600.0, 10.0, false, 72.0),
        ]);
        assert_eq!(
            out,
            "first paragraph line a first paragraph line b\n\n\
             **bold** and plain words here\n\nmore normal text for the page\n"
        );
    }

    #[test]
    fn an_end_of_line_hyphen_joins_the_word() {
        let out = md(&[
            ("the quick informa-", 700.0, 10.0, false, 72.0),
            ("tion about a thing", 688.0, 10.0, false, 72.0),
            ("a -", 676.0, 10.0, false, 72.0),
            ("Next one", 664.0, 10.0, false, 72.0),
        ]);
        assert_eq!(out, "the quick information about a thing a - Next one\n");
    }

    #[test]
    fn bullets_and_numbers_become_list_items_with_nesting() {
        let out = md(&[
            ("Intro line before the list", 720.0, 10.0, false, 72.0),
            ("• first bullet", 690.0, 10.0, false, 72.0),
            ("wrapped continuation", 678.0, 10.0, false, 80.0),
            ("• second bullet", 666.0, 10.0, false, 72.0),
            ("- nested bullet", 654.0, 10.0, false, 90.0),
            ("1. one", 620.0, 10.0, false, 72.0),
            ("2) two", 608.0, 10.0, false, 72.0),
            ("2024 was a year", 560.0, 10.0, false, 72.0),
        ]);
        assert_eq!(
            out,
            "Intro line before the list\n\n\
             - first bullet wrapped continuation\n- second bullet\n    - nested bullet\n\n\
             1. one\n2. two\n\n2024 was a year\n"
        );
    }

    #[test]
    fn page_numbers_and_repeated_footers_are_dropped_but_body_text_stays() {
        let pages: Vec<PageData> = (0..3)
            .map(|n| {
                data(
                    n,
                    page(&[
                        ("Annual Report 2024", 760.0, 9.0, false, 72.0),
                        (
                            &format!("Body of page {n} is here"),
                            600.0,
                            10.0,
                            false,
                            72.0,
                        ),
                        ("3", 400.0, 10.0, false, 72.0),
                        (&format!("Page {} of 3", n + 1), 30.0, 9.0, false, 280.0),
                        ("Confidential", 20.0, 9.0, false, 72.0),
                    ]),
                )
            })
            .collect();
        let out = render(&convert(&pages));
        assert_eq!(
            out,
            "Body of page 0 is here\n\n3\n\nBody of page 1 is here\n\n3\n\nBody of page 2 is here\n\n3\n"
        );
    }

    #[test]
    fn a_footer_on_a_single_page_is_kept_unless_it_is_a_page_number() {
        let out = md(&[
            ("Only body text on the page", 600.0, 10.0, false, 72.0),
            ("Confidential", 20.0, 9.0, false, 72.0),
            ("- 4 -", 10.0, 9.0, false, 72.0),
        ]);
        assert_eq!(out, "Only body text on the page\n\nConfidential\n");
    }

    #[test]
    fn images_sit_at_their_vertical_position() {
        let mut p = data(
            2,
            page(&[
                ("above the picture", 700.0, 10.0, false, 72.0),
                ("below the picture", 500.0, 10.0, false, 72.0),
            ]),
        );
        p.images.push(PageImage {
            rect: Rect::new(72.0, 560.0, 200.0, 660.0),
            name: "page3-img1.png".into(),
        });
        assert_eq!(
            render(&convert(&[p])),
            "above the picture\n\n![](assets/page3-img1.png)\n\nbelow the picture\n"
        );
    }

    #[test]
    fn markdown_characters_in_text_are_escaped() {
        let out = md(&[("a_b *c* [d]", 700.0, 10.0, false, 72.0)]);
        assert_eq!(out, "a\\_b \\*c\\* \\[d\\]\n");
    }

    /// A two-page report: headings, a wrapped hyphenated paragraph, a list,
    /// an image on page 1, and the same footer on both pages.
    fn report() -> Document {
        use crate::document::testing::{pdf_with, Item};
        let footer = |n: usize| {
            vec![
                Item::text(72.0, 30.0, 9.0, "Acme Corp internal"),
                Item::text(500.0, 30.0, 9.0, &format!("Page {n}")),
            ]
        };
        let mut p1 = vec![
            Item::text(72.0, 700.0, 24.0, "Quarterly Report").bold(),
            Item::text(72.0, 660.0, 16.0, "Summary").bold(),
            Item::text(
                72.0,
                630.0,
                11.0,
                "This paragraph wraps across two lines with a hyphen-",
            ),
            Item::text(72.0, 617.0, 11.0, "ated word and ends here."),
            Item::text(72.0, 590.0, 11.0, "Some"),
            Item::text(104.0, 590.0, 11.0, "bold").bold(),
            Item::text(135.0, 590.0, 11.0, "and"),
            Item::text(160.0, 590.0, 11.0, "italic").italic(),
            Item::text(72.0, 560.0, 11.0, "- first point"),
            Item::text(72.0, 546.0, 11.0, "- second point"),
            Item::Image {
                x: 72.0,
                y: 380.0,
                w: 100.0,
                h: 100.0,
                image: image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                    8,
                    8,
                    image::Rgba([200, 30, 30, 255]),
                )),
            },
            Item::text(72.0, 340.0, 11.0, "Text after the picture."),
        ];
        p1.extend(footer(1));
        let mut p2 = vec![
            Item::text(72.0, 700.0, 16.0, "Details").bold(),
            Item::text(72.0, 670.0, 11.0, "1. step one"),
            Item::text(72.0, 656.0, 11.0, "2. step two"),
        ];
        p2.extend(footer(2));
        pdf_with(vec![p1, p2])
    }

    #[test]
    fn a_generated_pdf_converts_end_to_end() {
        let md = report()
            .markdown(&[0, 1], &MarkdownOptions::default())
            .unwrap();
        assert_eq!(
            md.text,
            "# Quarterly Report\n\n## Summary\n\n\
             This paragraph wraps across two lines with a hyphenated word and ends here.\n\n\
             Some **bold** and *italic*\n\n\
             - first point\n- second point\n\n\
             ![](assets/page1-img1.png)\n\nText after the picture.\n\n\
             ## Details\n\n1. step one\n2. step two\n"
        );
        assert_eq!(md.assets.len(), 1);
        assert_eq!(md.assets[0].name, "page1-img1.png");
        let img = image::load_from_memory(&md.assets[0].png).unwrap();
        assert_eq!((img.width(), img.height()), (8, 8));
        assert!(md
            .blocks
            .iter()
            .any(|b| b.page == 1 && matches!(b.kind, BlockKind::Heading { level: 2, .. })));
    }

    #[test]
    fn images_can_be_left_out_and_pages_chosen() {
        let md = report()
            .markdown(
                &[1],
                &MarkdownOptions {
                    images: false,
                    tables: true,
                },
            )
            .unwrap();
        assert_eq!(
            md.text,
            "## Details\n\n1. step one\n2. step two\n\nAcme Corp internal Page 2\n"
        );
        let md = report()
            .markdown(
                &[0],
                &MarkdownOptions {
                    images: false,
                    tables: true,
                },
            )
            .unwrap();
        assert!(!md.text.contains("!["), "{}", md.text);
        assert!(md.assets.is_empty());
    }

    /// A paragraph, a ruled table, then another paragraph.
    fn table_doc() -> Document {
        use crate::document::testing::{pdf_with, Item};
        let mut items = vec![Item::text(72.0, 700.0, 11.0, "Before the table.")];
        for y in [660.0, 630.0, 600.0] {
            items.push(Item::line(72.0, y, 372.0, y, 1.0));
        }
        for x in [72.0, 222.0, 372.0] {
            items.push(Item::line(x, 600.0, x, 660.0, 1.0));
        }
        for (x, y, t) in [
            (80.0, 640.0, "Key"),
            (230.0, 640.0, "Value"),
            (80.0, 610.0, "a|b"),
            (230.0, 610.0, "42"),
        ] {
            items.push(Item::text(x, y, 11.0, t));
        }
        items.push(Item::text(72.0, 560.0, 11.0, "After the table."));
        pdf_with(vec![items])
    }

    #[test]
    fn a_table_is_placed_between_paragraphs_and_its_text_is_not_repeated() {
        let md = table_doc()
            .markdown(&[0], &MarkdownOptions::default())
            .unwrap();
        assert_eq!(
            md.text,
            "Before the table.\n\n| Key | Value |\n| --- | --- |\n| a\\|b | 42 |\n\nAfter the table.\n"
        );
        assert!(md
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Table { .. })));
    }

    #[test]
    fn tables_can_be_turned_off() {
        let md = table_doc()
            .markdown(
                &[0],
                &MarkdownOptions {
                    images: false,
                    tables: false,
                },
            )
            .unwrap();
        assert!(
            !md.text.contains('|') || md.text.contains("a|b"),
            "{}",
            md.text
        );
        assert!(!md.text.contains("---"), "{}", md.text);
        assert!(md.text.contains("Key"));
    }

    #[test]
    fn page_number_detection() {
        for s in ["3", "- 3 -", "Page 3", "page 3 of 10", "3 / 10", "3/10"] {
            assert!(is_page_number(s), "{s}");
        }
        for s in ["", "Page", "3 apples", "Chapter 3", "1.5"] {
            assert!(!is_page_number(s), "{s}");
        }
    }
}
