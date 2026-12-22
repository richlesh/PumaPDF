// SPDX-License-Identifier: AGPL-3.0-or-later
//! PumaPDF's PDF engine, built on PDFium through `pdfium-render`.
//!
//! - [`engine`] finds and loads the PDFium library once per process.
//! - [`pages`] parses page-range strings such as `1-3,5,8-`.
//! - [`document`] opens a PDF, renders pages, exports PNGs, and removes or
//!   extracts pages.

pub mod document;
pub mod engine;
pub mod forms;
pub mod pages;
pub mod signatures;
pub mod stamp;

pub use document::Document;
pub use forms::{FieldKind, FieldValue, FormField};
pub use pages::{parse_page_ranges, split_every, PageRangeError};
pub use stamp::TextStyle;

/// PumaPDF's errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not load the PDFium library: {0}")]
    Engine(String),
    #[error("PDF error: {0}")]
    Pdf(#[from] pdfium_render::prelude::PdfiumError),
    #[error(transparent)]
    Pages(#[from] PageRangeError),
    #[error("page {page} does not exist (the document has {count} pages)")]
    NoSuchPage { page: usize, count: usize },
    #[error("cannot remove every page of a document")]
    WouldBeEmpty,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("no form field named {0:?}")]
    NoSuchField(String),
    #[error("form field {0:?} is read-only")]
    FieldReadOnly(String),
    #[error("cannot set form field {field:?}: {reason}")]
    BadFieldValue { field: String, reason: String },
    #[error("{0}")]
    BadStamp(String),
    #[error("invalid signature name {0:?}")]
    BadSignatureName(String),
    #[error("no saved signature named {0:?}")]
    NoSuchSignature(String),
    #[error("the image has no dark content to use as a signature")]
    BlankSignature,
}

pub type Result<T> = std::result::Result<T, Error>;

/// A rectangle in PDF points, with the origin at the bottom left of the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
    pub top: f32,
}
