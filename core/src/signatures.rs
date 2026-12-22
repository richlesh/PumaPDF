// SPDX-License-Identifier: AGPL-3.0-or-later
//! A folder of saved signature PNGs, and turning a scan or photo of a
//! signature into a transparent PNG.

use crate::{Error, Result};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::path::{Path, PathBuf};

/// Pixels at least this bright (0-255) become fully transparent.
const WHITE_ABOVE: f32 = 235.0;
/// Pixels at most this bright stay fully opaque. Between the two the alpha
/// ramps linearly, which keeps the smooth edge of a pen stroke.
const INK_BELOW: f32 = 150.0;
/// Transparent margin kept around the cropped signature, in pixels.
const PADDING: u32 = 4;

/// Saved signature PNGs, one file per name, in one folder (the GUI uses
/// `~/.config/glowingcat/pumapdf-signatures/`). The folder is created on the
/// first save.
#[derive(Debug, Clone)]
pub struct SignatureStore {
    dir: PathBuf,
}

impl SignatureStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The saved names, sorted. A missing folder is an empty library.
    pub fn list(&self) -> Result<Vec<String>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut names = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "png") {
                if let Some(stem) = path.file_stem() {
                    names.push(stem.to_string_lossy().into_owned());
                }
            }
        }
        names.sort_unstable();
        Ok(names)
    }

    /// Save `png` as `name`, replacing a signature of the same name. The
    /// bytes must be a PNG. Returns the file written.
    pub fn save(&self, name: &str, png: &[u8]) -> Result<PathBuf> {
        let path = self.path(name)?;
        image::load_from_memory_with_format(png, ImageFormat::Png)?;
        std::fs::create_dir_all(&self.dir)?;
        let tmp = path.with_extension("png.pumapdf-tmp");
        std::fs::write(&tmp, png)?;
        std::fs::rename(&tmp, &path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        Ok(path)
    }

    /// The PNG bytes saved as `name`.
    pub fn load(&self, name: &str) -> Result<Vec<u8>> {
        match std::fs::read(self.path(name)?) {
            Ok(b) => Ok(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(Error::NoSuchSignature(name.to_string()))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        match std::fs::remove_file(self.path(name)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Err(Error::NoSuchSignature(name.to_string()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// The file for `name`. Names are plain file stems: no separators, no
    /// leading dot, so a name can never leave the folder.
    fn path(&self, name: &str) -> Result<PathBuf> {
        let bad = name.trim().is_empty()
            || name != name.trim()
            || name.starts_with('.')
            || name
                .chars()
                .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c));
        if bad {
            return Err(Error::BadSignatureName(name.to_string()));
        }
        Ok(self.dir.join(format!("{name}.png")))
    }
}

/// Turn the picture at `path` (PNG or JPEG: a scan or a photo of a signature
/// on white paper) into PNG bytes with a transparent background, cropped to
/// the ink. Near-white pixels become transparent, dark pixels stay opaque,
/// and grays in between become partly transparent. Colors are kept, so blue
/// ink stays blue. A photo with uneven lighting or a gray page needs
/// brightening first; the thresholds are fixed.
pub fn signature_from_image(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let image = image::open(path.as_ref())?;
    signature_from_dynamic(image)
}

fn signature_from_dynamic(image: DynamicImage) -> Result<Vec<u8>> {
    let mut img = image.to_rgba8();
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let [r, g, b, a] = p.0;
        let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        let ink = ((WHITE_ABOVE - luma) / (WHITE_ABOVE - INK_BELOW)).clamp(0.0, 1.0);
        let alpha = (ink * a as f32).round() as u8;
        *p = Rgba([r, g, b, alpha]);
        if alpha > 0 {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if min_x == u32::MAX {
        return Err(Error::BlankSignature);
    }
    let x0 = min_x.saturating_sub(PADDING);
    let y0 = min_y.saturating_sub(PADDING);
    let x1 = (max_x + PADDING).min(img.width() - 1);
    let y1 = (max_y + PADDING).min(img.height() - 1);
    let cropped: RgbaImage =
        image::imageops::crop_imm(&img, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image();
    let mut out = std::io::Cursor::new(Vec::new());
    cropped.write_to(&mut out, ImageFormat::Png)?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn the_store_saves_lists_loads_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let store = SignatureStore::new(dir.path().join("sigs"));
        assert!(store.list().unwrap().is_empty(), "missing folder is empty");
        let bytes = png(&RgbaImage::from_pixel(3, 3, Rgba([0, 0, 0, 255])));
        store.save("work", &bytes).unwrap();
        store.save("Anna B", &bytes).unwrap();
        assert_eq!(store.list().unwrap(), ["Anna B", "work"]);
        assert_eq!(store.load("work").unwrap(), bytes);
        store.delete("work").unwrap();
        assert_eq!(store.list().unwrap(), ["Anna B"]);
        assert!(matches!(store.load("work"), Err(Error::NoSuchSignature(_))));
        assert!(matches!(
            store.delete("work"),
            Err(Error::NoSuchSignature(_))
        ));
    }

    #[test]
    fn names_cannot_escape_the_folder_and_only_png_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = SignatureStore::new(dir.path());
        let bytes = png(&RgbaImage::new(2, 2));
        for bad in ["", " ", "../x", "a/b", "a\\b", ".hidden", "x "] {
            assert!(
                matches!(store.save(bad, &bytes), Err(Error::BadSignatureName(_))),
                "{bad:?}"
            );
        }
        assert!(matches!(store.save("ok", b"GIF89a"), Err(Error::Image(_))));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_scan_becomes_transparent_and_cropped_to_the_ink() {
        // 100x60 white page with a 10x4 dark-blue stroke at (30, 20).
        let mut page = RgbaImage::from_pixel(100, 60, Rgba([250, 250, 250, 255]));
        for y in 20..24 {
            for x in 30..40 {
                page.put_pixel(x, y, Rgba([10, 10, 120, 255]));
            }
        }
        let out = image::load_from_memory(
            &signature_from_dynamic(DynamicImage::ImageRgba8(page)).unwrap(),
        )
        .unwrap()
        .to_rgba8();
        assert_eq!(
            (out.width(), out.height()),
            (10 + 2 * PADDING, 4 + 2 * PADDING)
        );
        assert_eq!(out.get_pixel(0, 0).0[3], 0, "margin is transparent");
        let ink = out.get_pixel(PADDING + 5, PADDING + 1).0;
        assert_eq!(ink, [10, 10, 120, 255], "ink keeps its color and is opaque");
    }

    #[test]
    fn a_blank_page_is_refused() {
        let page = RgbaImage::from_pixel(10, 10, Rgba([255, 255, 255, 255]));
        assert!(matches!(
            signature_from_dynamic(DynamicImage::ImageRgba8(page)),
            Err(Error::BlankSignature)
        ));
    }

    #[test]
    fn a_file_on_disk_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan.png");
        let mut page = RgbaImage::from_pixel(20, 20, Rgba([255, 255, 255, 255]));
        page.put_pixel(5, 5, Rgba([0, 0, 0, 255]));
        std::fs::write(&path, png(&page)).unwrap();
        let out = image::load_from_memory(&signature_from_image(&path).unwrap()).unwrap();
        assert_eq!(
            (out.width(), out.height()),
            (1 + 2 * PADDING, 1 + 2 * PADDING)
        );
    }
}
