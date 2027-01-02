// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional AI features for PumaPDF: cleanup of extracted Markdown, OCR, tables and formulas.
//!
//! Talks to an OpenAI-compatible endpoint (OpenAI, Ollama, LM Studio, ...) or to Anthropic
//! over blocking HTTPS (rustls), or runs the Kiro CLI (`kiro-cli`) as a child process. Nothing here touches PDFium; callers pass text and PNG bytes.
//! API keys are never logged or included in error messages.

mod client;
mod config;
mod kiro;
mod tasks;

pub use client::{AiClient, PngBytes};
pub use config::{AiConfig, Provider};
pub use kiro::{list_models as list_kiro_models, resolve_binary as find_kiro_cli};
pub use tasks::{split_chunks, DEFAULT_CHUNK_CHARS};

/// Errors from AI requests.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no API key: set it in the settings or in {0}")]
    MissingKey(&'static str),
    #[error("{0}")]
    Cli(String),
    #[error("AI service returned HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("could not reach the AI service: {0}")]
    Transport(String),
    #[error("unexpected response from the AI service: {0}")]
    Parse(String),
    #[error("the AI service returned no text")]
    Empty,
}

pub type Result<T> = std::result::Result<T, Error>;
