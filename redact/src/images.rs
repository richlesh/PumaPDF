// SPDX-License-Identifier: AGPL-3.0-or-later
//! Image files decoded for placing on pages: PNG, JPEG, TIFF and JPEG 2000
//! through MuPDF's decoders, and HEIC/HEIF through macOS's `sips`.

use crate::{Error, Result};
use image::RgbaImage;
use std::path::Path;

/// A decoded image and its resolution in dots per inch, when the file says.
pub struct Decoded {
    pub image: RgbaImage,
    pub dpi: Option<(f32, f32)>,
}

/// File extensions [`decode`] reads (lower case).
pub const EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "tif", "tiff", "heic", "heif", "jp2", "j2k", "jpx", "jpf",
];

/// Whether `path` names an image [`decode`] can read.
pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Read the image at `path`. A multi-page TIFF gives its first page.
pub fn decode(path: &Path) -> Result<Decoded> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "heic" || ext == "heif" {
        return decode_heic(path);
    }
    let bytes = std::fs::read(path)?;
    decode_bytes(&bytes)
}

fn decode_bytes(bytes: &[u8]) -> Result<Decoded> {
    let img = mupdf::Image::from_bytes(bytes)?;
    let (xres, yres) = img.resolution();
    let pix = img.to_pixmap()?;
    let (w, h) = (pix.width(), pix.height());
    let n = pix.n() as usize;
    let alpha = pix.alpha();
    let colors = n - usize::from(alpha);
    let stride = pix.stride().unsigned_abs();
    let samples = pix.samples();
    let mut out = RgbaImage::new(w, h);
    for y in 0..h as usize {
        let row = &samples[y * stride..];
        for x in 0..w as usize {
            let p = &row[x * n..x * n + n];
            let a = if alpha { p[n - 1] } else { 255 };
            let [r, g, b] = match colors {
                1 => [p[0]; 3],
                3 => [p[0], p[1], p[2]],
                4 => {
                    // CMYK, converted simply.
                    let k = 255 - p[3] as u16;
                    let ch = |c: u8| ((255 - c as u16) * k / 255) as u8;
                    [ch(p[0]), ch(p[1]), ch(p[2])]
                }
                _ => {
                    return Err(Error::Image(format!(
                        "unsupported image with {n} components"
                    )))
                }
            };
            out.put_pixel(x as u32, y as u32, image::Rgba([r, g, b, a]));
        }
    }
    let dpi = (xres > 0 && yres > 0).then_some((xres as f32, yres as f32));
    Ok(Decoded { image: out, dpi })
}

/// HEIC has no decoder in MuPDF; macOS converts it with `sips`.
#[cfg(target_os = "macos")]
fn decode_heic(path: &Path) -> Result<Decoded> {
    let dir = std::env::temp_dir().join(format!("pumapdf-heic-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let out = dir.join("image.png");
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "png"])
        .arg(path)
        .arg("--out")
        .arg(&out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    let result = if status.success() {
        std::fs::read(&out)
            .map_err(Error::from)
            .and_then(|b| decode_bytes(&b))
    } else {
        Err(Error::Image(
            "macOS could not convert the HEIC image".into(),
        ))
    };
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[cfg(not(target_os = "macos"))]
fn decode_heic(_path: &Path) -> Result<Decoded> {
    Err(Error::Image(
        "HEIC images can only be added on macOS. Convert it to JPEG or PNG first.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RgbaImage {
        RgbaImage::from_fn(30, 20, |x, _| {
            if x < 15 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        })
    }

    #[test]
    fn png_and_jpeg_decode() {
        let dir = tempfile::tempdir().unwrap();
        for (name, fmt) in [
            ("a.png", image::ImageFormat::Png),
            ("a.jpg", image::ImageFormat::Jpeg),
        ] {
            let path = dir.path().join(name);
            image::DynamicImage::ImageRgba8(sample())
                .to_rgb8()
                .save_with_format(&path, fmt)
                .unwrap();
            assert!(is_image(&path));
            let d = decode(&path).unwrap();
            assert_eq!(d.image.dimensions(), (30, 20), "{name}");
            let left = d.image.get_pixel(3, 10).0;
            let right = d.image.get_pixel(27, 10).0;
            assert!(left[0] > 200 && left[2] < 60, "{name}: {left:?}");
            assert!(right[2] > 200 && right[0] < 60, "{name}: {right:?}");
        }
        assert!(!is_image(Path::new("x.pdf")));
    }

    /// TIFF, JPEG 2000 and HEIC samples made by macOS `sips` (skipped elsewhere).
    #[cfg(target_os = "macos")]
    #[test]
    fn tiff_jpeg2000_and_heic_decode() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        image::DynamicImage::ImageRgba8(sample())
            .save(&png)
            .unwrap();
        for (ext, fmt) in [("tif", "tiff"), ("jp2", "jp2"), ("heic", "heic")] {
            let out = dir.path().join(format!("a.{ext}"));
            let ok = std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", fmt])
                .arg(&png)
                .arg("--out")
                .arg(&out)
                .output()
                .is_ok_and(|o| o.status.success() && out.exists());
            if !ok {
                eprintln!("sips cannot write {fmt}; skipped");
                continue;
            }
            let d = decode(&out).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert_eq!(d.image.dimensions(), (30, 20), "{ext}");
            let left = d.image.get_pixel(3, 10).0;
            assert!(left[0] > 180 && left[2] < 90, "{ext}: {left:?}");
        }
    }
}
