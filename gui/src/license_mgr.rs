// SPDX-License-Identifier: AGPL-3.0-or-later
//! PumaPDF's settings and license check, on top of GlowingCatRustKit. Both
//! are stored together in `~/.config/glowingcat/pumapdf-settings.json`.

use glowingcat_rust_kit as kit;
use serde::{Deserialize, Serialize};

use crate::license::LICENSE_SALT;

/// The settings file: the kit's shared fields plus [`Prefs`].
pub type Settings = kit::Settings<Prefs>;

/// Unlicensed users see the donation splash every this many opened documents
/// (and at startup).
pub const NAG_EVERY: u64 = 10;

/// PumaPDF's own settings.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Prefs {
    /// Folder of the last opened or saved file, for the file dialogs.
    #[serde(default)]
    pub last_dir: String,
    /// Resolution last used for PNG export.
    #[serde(default = "default_png_dpi")]
    pub png_dpi: u32,
    /// OCR language last used (the engine's code).
    #[serde(default)]
    pub ocr_language: String,
    /// Image format last used for Export Pages as Images (its name).
    #[serde(default)]
    pub export_format: String,
    /// The optional AI service (Settings > AI service).
    #[serde(default)]
    pub ai: pumapdf_ai::AiConfig,
    /// The Highlight color per theme (Settings); blank follows the OS.
    #[serde(
        default,
        skip_serializing_if = "kit::highlight::UserHighlight::is_unset"
    )]
    pub highlight: kit::highlight::UserHighlight,
}

fn default_png_dpi() -> u32 {
    150
}

impl kit::AppSettings for Prefs {
    const SLUG: &'static str = "pumapdf";
    const LICENSE_SALT: &'static str = LICENSE_SALT;
    fn sanitize(&mut self) {
        self.highlight = std::mem::take(&mut self.highlight).sanitized();
    }
}

/// Whether `key` is a valid PumaPDF license for `email`.
pub fn is_valid(key: &str, email: &str) -> bool {
    kit::license::is_valid(LICENSE_SALT, key, email)
}

#[cfg(test)]
pub fn expected_key(email: &str) -> String {
    kit::license::expected_key(LICENSE_SALT, email)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_prefs_get_defaults() {
        let s = Settings::from_json("{}");
        assert_eq!(s.png_dpi, 150);
        assert_eq!(s.last_dir, "");
    }

    #[test]
    fn the_expected_key_is_valid_and_others_are_not() {
        let key = expected_key("a@b.c");
        assert!(is_valid(&key, "a@b.c"));
        assert!(!is_valid(&key, "x@b.c"));
    }
}
