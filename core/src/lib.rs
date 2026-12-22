// SPDX-License-Identifier: AGPL-3.0-or-later
//! PumaPDF's PDF engine, built on PDFium through `pdfium-render`.
//!
//! - [`engine`] finds and loads the PDFium library once per process.
//! - [`pages`] parses page-range strings such as `1-3,5,8-`.
//! - [`print`] lists printers and prints pages (`lp` on macOS and Linux, GDI
//!   on Windows).
//! - [`document`] opens a PDF, renders pages, exports PNGs, and removes or
//!   extracts pages.

pub mod document;
pub mod engine;
pub mod pages;
pub mod print;

pub use document::Document;
pub use pages::{parse_page_ranges, split_every, PageRangeError};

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
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
}

pub type Result<T> = std::result::Result<T, Error>;
