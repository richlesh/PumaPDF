// SPDX-License-Identifier: AGPL-3.0-or-later
//! Finds the PDFium shared library and binds it once per process.
//!
//! PDFium is shipped beside the executables by the release workflow:
//!
//! | Platform | Location |
//! |---|---|
//! | macOS | `PumaPDF.app/Contents/Frameworks/libpdfium.dylib` (the CLI is in `Contents/Resources/bin`) |
//! | Windows | `pdfium.dll` next to the `.exe` |
//! | Linux | `/usr/lib/pumapdf/libpdfium.so`, or next to the binary in the tarball |
//!
//! Development builds use `vendor/pdfium/<platform>/lib`, filled in by
//! `scripts/fetch_pdfium.sh`. `PUMAPDF_PDFIUM_DIR` overrides all of these.

use crate::{Error, Result};
use pdfium_render::prelude::Pdfium;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Environment variable naming a folder that holds the PDFium library.
pub const PDFIUM_DIR_ENV: &str = "PUMAPDF_PDFIUM_DIR";

static PDFIUM: OnceLock<std::result::Result<Pdfium, String>> = OnceLock::new();

/// The process-wide PDFium instance, loaded on first use.
pub fn pdfium() -> Result<&'static Pdfium> {
    PDFIUM
        .get_or_init(load)
        .as_ref()
        .map_err(|e| Error::Engine(e.clone()))
}

/// The vendor folder name for the platform this binary was built for.
pub fn vendor_platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "mac-arm64",
        ("macos", _) => "mac-x64",
        ("windows", "aarch64") => "win-arm64",
        ("windows", _) => "win-x64",
        ("linux", "aarch64") => "linux-arm64",
        _ => "linux-x64",
    }
}

/// Folders searched for the PDFium library, in order.
pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os(PDFIUM_DIR_ENV) {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        dirs.push(exe_dir.join("../Frameworks")); // macOS .app bundle
        dirs.push(exe_dir.join("../../Frameworks")); // macOS CLI in Resources/bin
        dirs.push(exe_dir.clone()); // Windows, Linux tarball
        dirs.push(exe_dir.join("../lib/pumapdf")); // Linux .deb/.rpm
    }
    // Development builds: the checkout's vendor folder. Windows keeps the DLL
    // in bin/.
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/pdfium")
        .join(vendor_platform());
    dirs.push(vendor.join("lib"));
    dirs.push(vendor.join("bin"));
    dirs
}

fn load() -> std::result::Result<Pdfium, String> {
    let mut tried = Vec::new();
    for dir in search_dirs() {
        let lib = Pdfium::pdfium_platform_library_name_at_path(&dir);
        if lib.is_file() {
            return Pdfium::bind_to_library(&lib)
                .map(Pdfium::new)
                .map_err(|e| format!("{}: {e}", lib.display()));
        }
        tried.push(dir.display().to_string());
    }
    Pdfium::bind_to_system_library()
        .map(Pdfium::new)
        .map_err(|e| {
            format!(
                "{e}; not found in {} or the system library path \
                 (run scripts/fetch_pdfium.sh, or set {PDFIUM_DIR_ENV})",
                tried.join(", ")
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vendor_folder_is_searched_last_before_the_system() {
        let dirs = search_dirs();
        let last = dirs.last().unwrap().to_string_lossy().replace('\\', "/");
        assert!(last.ends_with(&format!("vendor/pdfium/{}/bin", vendor_platform())));
    }

    #[test]
    fn pdfium_loads_from_the_vendor_folder() {
        pdfium().expect("run scripts/fetch_pdfium.sh first");
    }
}
