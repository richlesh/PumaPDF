// SPDX-License-Identifier: AGPL-3.0-or-later
//! PumaPDF's PDF engine, built on PDFium through `pdfium-render`.
//!
//! - [`engine`] finds and loads the PDFium library once per process.
//! - [`pages`] parses page-range strings such as `1-3,5,8-`.
//! - [`print`] lists printers and prints pages (`lp` on macOS and Linux, GDI
//!   on Windows).
//! - [`text`] reads characters, words and lines, selection and search.
//! - [`links`] lists the links of a page.
//! - [`markdown`] rebuilds headings, paragraphs, lists, tables and images as Markdown.
//! - [`tables`] finds ruled and borderless tables on a page.
//! - [`textbundle`] writes Markdown and its images as a `.textbundle` folder.
//! - [`merge`] joins documents and reorders pages.
//! - [`compare`] diffs two documents: text per page and rendered pixels.
//! - [`document`] opens a PDF, renders pages, exports PNGs, and removes or
//!   extracts pages.

pub mod compare;
pub mod document;
pub mod engine;
pub mod forms;
pub mod links;
pub mod markdown;
pub mod merge;
pub mod objects;
pub mod ocr;
pub mod pages;
pub mod print;
pub mod signatures;
pub mod stamp;
pub mod tables;
pub mod text;
pub mod textbundle;
pub mod view;

pub use document::{Document, ExportFormat};
pub use forms::{FieldKind, FieldValue, FormField, FormWidget};
pub use links::{LinkTarget, PageLink};
pub use objects::{MovableItem, TextInfo};
pub use pages::{parse_page_ranges, split_every, PageRangeError};
pub use stamp::TextStyle;
pub use tables::Table;
pub use text::{CharBox, Rect, TextLine, Word};
pub use view::PageTransform;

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
    #[error("printing failed: {0}")]
    Print(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0} already exists and is not empty (use overwrite to replace it)")]
    BundleExists(std::path::PathBuf),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error(transparent)]
    Order(#[from] merge::OrderError),
    #[error("OCR: {0}")]
    Ocr(String),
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
