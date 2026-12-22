// SPDX-License-Identifier: AGPL-3.0-or-later
//! Prompted tasks built on [`AiClient::chat`].
use crate::{AiClient, Result};

/// Default size limit, in characters, for one `clean_markdown` request.
pub const DEFAULT_CHUNK_CHARS: usize = 12_000;

const CLEAN_SYSTEM: &str = "You repair Markdown that was extracted from a PDF. Fix broken line \
wraps inside paragraphs, words split by end-of-line hyphenation, reading order (for example \
columns or stray headers and footers), heading levels, and list formatting. Keep every fact, \
number and all of the original wording, and keep tables, links, images and code as they are. \
Never invent, add, summarize, translate or omit content. Reply with ONLY the corrected \
Markdown, with no preface, explanation or code fence around it.";

const OCR_SYSTEM: &str = "You transcribe a scanned document page. Output the visible text as \
Markdown: headings as #, lists as lists, tables as Markdown tables, in natural reading order. \
Transcribe exactly what is printed; if something is illegible write [illegible]. If the page \
has no text, reply with nothing. Never invent content. Reply with ONLY the Markdown, with no \
preface or code fence around it.";

const TABLE_SYSTEM: &str = "You convert a table shown in an image into a Markdown table (pipe \
syntax with a header separator row). Copy cell contents exactly. If text extracted from the \
PDF is supplied, use it to correct characters you cannot read, but the image decides the \
structure. Never invent cells or values. Reply with ONLY the Markdown table, with no preface \
or code fence around it.";

const FORMULA_SYSTEM: &str = "You convert a mathematical formula shown in an image into LaTeX. \
Reply with ONLY the LaTeX source, without $ or \\[ \\] delimiters and without a code fence. \
Never invent terms; if it is not a formula, reply with the text exactly as printed.";

impl AiClient {
    /// Repairs extracted Markdown. Input over [`DEFAULT_CHUNK_CHARS`] is split at
    /// heading/paragraph boundaries, cleaned piece by piece and rejoined.
    pub fn clean_markdown(&self, md: &str) -> Result<String> {
        self.clean_markdown_chunked(md, DEFAULT_CHUNK_CHARS)
    }

    pub fn clean_markdown_chunked(&self, md: &str, max_chars: usize) -> Result<String> {
        let mut out = Vec::new();
        for chunk in split_chunks(md, max_chars) {
            let prompt = format!("Fix this Markdown. Return ONLY the Markdown.\n\n{chunk}");
            out.push(strip_fence(&self.chat(CLEAN_SYSTEM, &prompt, &[])?));
        }
        Ok(out.join("\n\n"))
    }

    /// Transcribes a rendered page image to Markdown.
    pub fn ocr_page(&self, png: &[u8]) -> Result<String> {
        let r = self.chat(OCR_SYSTEM, "Transcribe this page.", &[png.to_vec()])?;
        Ok(strip_fence(&r))
    }

    /// Converts a table image to a Markdown table; `extracted_text` is optional PDF text.
    pub fn table_to_markdown(&self, png: &[u8], extracted_text: Option<&str>) -> Result<String> {
        let mut p = String::from("Convert this table to a Markdown table.");
        if let Some(t) = extracted_text.filter(|t| !t.trim().is_empty()) {
            p.push_str("\n\nText extracted from the PDF for this region:\n");
            p.push_str(t);
        }
        Ok(strip_fence(&self.chat(
            TABLE_SYSTEM,
            &p,
            &[png.to_vec()],
        )?))
    }

    /// Converts a formula image to LaTeX without math delimiters.
    pub fn formula_to_latex(&self, png: &[u8]) -> Result<String> {
        let r = self.chat(
            FORMULA_SYSTEM,
            "Convert this formula to LaTeX.",
            &[png.to_vec()],
        )?;
        Ok(strip_delimiters(&strip_fence(&r)))
    }
}

/// Removes one wrapping ``` fence (any language tag) that models add despite instructions.
fn strip_fence(s: &str) -> String {
    let t = s.trim();
    if let Some(body) = t.strip_prefix("```").and_then(|r| r.strip_suffix("```")) {
        let body = body.split_once('\n').map_or("", |(_, b)| b);
        return body.trim().to_string();
    }
    t.to_string()
}

fn strip_delimiters(s: &str) -> String {
    let t = s.trim();
    for (a, b) in [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)"), ("$", "$")] {
        if let Some(inner) = t.strip_prefix(a).and_then(|r| r.strip_suffix(b)) {
            return inner.trim().to_string();
        }
    }
    t.to_string()
}

/// Splits Markdown into pieces of at most `max_chars` characters (when possible), cutting only
/// between blocks (blank-line separated; fenced code is never cut at its inner blank lines)
/// and preferring a cut before a heading. A single block longer than the limit is cut at line
/// boundaries, and a single line longer than the limit is cut by characters.
/// shortcut: sizes are characters, not tokens; lower the limit for small-context local models.
pub fn split_chunks(md: &str, max_chars: usize) -> Vec<String> {
    let max = max_chars.max(1);
    let mut blocks: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    let mut in_fence = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        if line.trim().is_empty() && !in_fence {
            if !cur.is_empty() {
                blocks.push(cur.join("\n"));
                cur.clear();
            }
        } else {
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        blocks.push(cur.join("\n"));
    }
    let len = |s: &str| s.chars().count();
    let mut pieces = Vec::new();
    for b in blocks {
        if len(&b) <= max {
            pieces.push(b);
        } else {
            pieces.extend(split_block(&b, max));
        }
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for p in pieces {
        let heading = p.starts_with('#');
        // Break before a heading once the chunk is at least half full.
        if !cur.is_empty() && (len(&cur) + 2 + len(&p) > max || (heading && len(&cur) * 2 >= max)) {
            chunks.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push_str("\n\n");
        }
        cur.push_str(&p);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

fn split_block(block: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in block.lines() {
        let n = line.chars().count();
        if n > max {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let chars: Vec<char> = line.chars().collect();
            out.extend(chars.chunks(max).map(|c| c.iter().collect::<String>()));
            continue;
        }
        if !cur.is_empty() && cur.chars().count() + 1 + n > max {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_respect_limit_and_keep_text() {
        let md = "# A\n\nfirst para\n\nsecond para\n\n# B\n\nthird para\n\n```\ncode\n\nmore\n```";
        let chunks = split_chunks(md, 30);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.chars().count() <= 30), "{chunks:?}");
        assert_eq!(chunks.join("\n\n"), md);
        assert!(chunks.iter().any(|c| c.contains("code\n\nmore")));
        assert_eq!(split_chunks(md, 10_000), vec![md.to_string()]);
        assert!(split_chunks("  \n", 10).is_empty());
    }

    #[test]
    fn oversize_block_and_line() {
        let long = "x".repeat(25);
        let chunks = split_chunks(&format!("a\nb\n{long}"), 10);
        assert!(chunks.iter().all(|c| c.chars().count() <= 10), "{chunks:?}");
        assert_eq!(chunks.join("").replace('\n', ""), format!("ab{long}"));
    }

    #[test]
    fn cleanup_of_replies() {
        assert_eq!(strip_fence("```markdown\n| a |\n```"), "| a |");
        assert_eq!(strip_fence("plain"), "plain");
        assert_eq!(strip_delimiters("$$x^2$$"), "x^2");
        assert_eq!(strip_delimiters("\\[ a \\]"), "a");
        assert_eq!(strip_delimiters("x^2"), "x^2");
    }
}
