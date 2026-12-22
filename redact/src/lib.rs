// SPDX-License-Identifier: AGPL-3.0-or-later
//! Redaction for PumaPDF.
//!
//! [`redact`] removes text, image pixels and vector paths under rectangles
//! from the page content with MuPDF, draws black bars, scrubs the metadata
//! that can repeat the redacted text, and writes a complete new file (never
//! an incremental update) with unreferenced objects dropped. [`verify`]
//! reopens the result with PDFium and fails if anything survived.
//! [`find_text_areas`] turns strings into the rectangles to redact.
//!
//! Coordinates are PDF user space in points, origin at the bottom left of
//! the (unrotated) page, the same space PDFium reports character boxes in.
//! Page numbers are zero-based, as in `pumapdf_core::Document`.
//!
//! This crate links MuPDF (AGPL-3.0), which is why it is separate from
//! `pumapdf-core`.

mod apply;
mod find;
mod sanitize;
pub mod testing;
mod verify;

pub use apply::{redact, redact_with_report};
pub use find::{find_text_areas, redacted_fragments};
pub use verify::{verify, Failure, VerifyReport};

/// A rectangle in PDF points, origin bottom left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
    pub top: f32,
}

impl Rect {
    pub fn new(left: f32, bottom: f32, right: f32, top: f32) -> Self {
        Self {
            left: left.min(right),
            bottom: bottom.min(top),
            right: left.max(right),
            top: bottom.max(top),
        }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.bottom && y <= self.top
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.bottom < other.top
            && other.bottom < self.top
    }
}

/// Rectangles to redact on one page (zero-based).
#[derive(Debug, Clone, PartialEq)]
pub struct RedactArea {
    pub page: usize,
    pub rects: Vec<Rect>,
}

/// What to do with an image that a redaction area touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageMode {
    /// Paint the covered pixels black and keep the rest of the image.
    #[default]
    Blank,
    /// Delete any image the area touches.
    Remove,
}

/// Options for [`redact`].
#[derive(Debug, Clone, PartialEq)]
pub struct RedactOptions {
    pub images: ImageMode,
    /// Remove vector paths that lie fully inside an area.
    pub paths: bool,
    /// Drop document info, XMP, thumbnails, attachments, JavaScript, and
    /// the bookmarks, annotations and form values that touch redacted text.
    pub sanitize: bool,
    /// Strings known to be secret (for example the ones a user typed to
    /// search for). Together with the text found under the areas they decide
    /// which bookmarks and form values are dropped.
    pub texts: Vec<String>,
}

impl Default for RedactOptions {
    fn default() -> Self {
        Self {
            images: ImageMode::Blank,
            paths: true,
            sanitize: true,
            texts: Vec::new(),
        }
    }
}

/// The output of [`redact_with_report`].
#[derive(Debug, Clone)]
pub struct Redacted {
    /// The redacted PDF.
    pub bytes: Vec<u8>,
    /// The text that was under the areas, normalized (see [`normalize`]),
    /// plus `RedactOptions::texts`. Pass it to [`verify`].
    pub strings: Vec<String>,
}

/// Errors from this crate.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Core(#[from] pumapdf_core::Error),
    #[error("MuPDF error: {0}")]
    Mupdf(#[from] mupdf::Error),
    #[error("PDF error: {0}")]
    Pdf(#[from] pdfium_render::prelude::PdfiumError),
    #[error("page {page} does not exist (the document has {count} pages)")]
    NoSuchPage { page: usize, count: usize },
    #[error("redaction area on page {page} is empty or not finite")]
    BadArea { page: usize },
    #[error("verification failed: {0}")]
    Verify(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Lower-case a string and collapse every run of whitespace to one space.
/// Redacted strings are compared in this form.
pub fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
