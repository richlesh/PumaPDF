// SPDX-License-Identifier: AGPL-3.0-or-later
//! Free text and images placed on a page: text for PDFs without form
//! fields, and signature images.

use crate::{Document, Error, Rect, Result};
use pdfium_render::prelude::*;

/// How [`Document::add_text`] draws text.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    /// A built-in font name, or the path of a TrueType (`.ttf`) file.
    ///
    /// Built-in names are `helvetica`, `times` and `courier`, each with an
    /// optional `-bold`, `-italic` or `-bolditalic` suffix (`times-bold`).
    /// Names are not case-sensitive. The built-in fonts cover Latin text
    /// only; a TrueType font is embedded in the PDF and can show any
    /// character it has glyphs for.
    pub font: String,
    /// Font size in points.
    pub size: f32,
    /// Fill color as red, green, blue.
    pub color: [u8; 3],
    /// Distance between baselines as a multiple of `size`.
    pub line_spacing: f32,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: "helvetica".into(),
            size: 12.0,
            color: [0, 0, 0],
            line_spacing: 1.2,
        }
    }
}

impl Document {
    /// Draw `text` on `page` (zero-based) with the baseline of its first line
    /// at (`x`, `y`) points from the bottom left of the page. `\n` starts a
    /// new line, placed `size * line_spacing` points lower. Long lines are
    /// not wrapped.
    pub fn add_text(
        &mut self,
        page: usize,
        x: f32,
        y: f32,
        text: &str,
        style: &TextStyle,
    ) -> Result<()> {
        if !(style.size.is_finite() && style.size > 0.0) {
            return Err(Error::BadStamp(format!(
                "font size {} is not positive",
                style.size
            )));
        }
        let mut p = self.page(page)?;
        let font = self.font_token(&style.font)?;
        let [r, g, b] = style.color;
        let step = style.size * style.line_spacing;
        for (i, line) in text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            let mut obj = p.objects_mut().create_text_object(
                PdfPoints::new(x),
                PdfPoints::new(y - step * i as f32),
                line,
                font,
                PdfPoints::new(style.size),
            )?;
            obj.set_fill_color(PdfColor::new(r, g, b, 255))?;
        }
        p.regenerate_content()?;
        Ok(())
    }

    /// Place a PNG on `page` (zero-based), scaled to fill `rect` (points from
    /// the bottom left of the page). The PNG's alpha channel is kept as a
    /// soft mask, so a signature with a transparent background lets the page
    /// show through. The aspect ratio is not preserved: choose a `rect` with
    /// the image's proportions.
    pub fn add_image(&mut self, page: usize, rect: Rect, png: &[u8]) -> Result<()> {
        let (w, h) = (rect.right - rect.left, rect.top - rect.bottom);
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return Err(Error::BadStamp(
                "the image rectangle must have a positive width and height".into(),
            ));
        }
        let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)?;
        let mut p = self.page(page)?;
        let mut obj = PdfPageImageObject::new_with_size(
            self.pdf(),
            &image,
            PdfPoints::new(w),
            PdfPoints::new(h),
        )?;
        obj.translate(PdfPoints::new(rect.left), PdfPoints::new(rect.bottom))?;
        p.objects_mut().add_image_object(obj)?;
        p.regenerate_content()?;
        Ok(())
    }

    fn font_token(&mut self, name: &str) -> Result<PdfFontToken> {
        let fonts = self.pdf_mut().fonts_mut();
        let key = name.to_ascii_lowercase().replace([' ', '_'], "-");
        let token = match key.as_str() {
            "helvetica" | "helvetica-regular" => fonts.helvetica(),
            "helvetica-bold" => fonts.helvetica_bold(),
            "helvetica-italic" | "helvetica-oblique" => fonts.helvetica_oblique(),
            "helvetica-bolditalic" | "helvetica-boldoblique" => fonts.helvetica_bold_oblique(),
            "times" | "times-roman" | "times-regular" => fonts.times_roman(),
            "times-bold" => fonts.times_bold(),
            "times-italic" => fonts.times_italic(),
            "times-bolditalic" => fonts.times_bold_italic(),
            "courier" | "courier-regular" => fonts.courier(),
            "courier-bold" => fonts.courier_bold(),
            "courier-italic" | "courier-oblique" => fonts.courier_oblique(),
            "courier-bolditalic" | "courier-boldoblique" => fonts.courier_bold_oblique(),
            _ => {
                let bytes = std::fs::read(name).map_err(|e| {
                    Error::BadStamp(format!(
                        "{name:?} is neither a built-in font nor a readable TrueType file ({e})"
                    ))
                })?;
                fonts.load_true_type_from_bytes(&bytes, true)?
            }
        };
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::numbered_pdf;

    fn dark_pixels(
        img: &image::RgbaImage,
        x: std::ops::Range<u32>,
        y: std::ops::Range<u32>,
    ) -> usize {
        y.flat_map(|y| x.clone().map(move |x| (x, y)))
            .filter(|&(x, y)| img.get_pixel(x, y).0[0] < 128)
            .count()
    }

    #[test]
    fn text_is_drawn_at_the_position_in_the_color_and_survives_a_save() {
        let mut doc = numbered_pdf(1);
        let style = TextStyle {
            font: "Courier-Bold".into(),
            size: 20.0,
            color: [255, 0, 0],
            ..Default::default()
        };
        doc.add_text(0, 100.0, 400.0, "Stamped", &style).unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        assert!(doc.page_text(0).unwrap().contains("Stamped"));
        let img = doc.render(0, 1.0).unwrap();
        // Baseline y=400 is pixel row 392; the text rises about 15 px above it.
        let red = |x, y| {
            let p = img.get_pixel(x, y).0;
            p[0] > 200 && p[1] < 80 && p[2] < 80
        };
        let hits = (370..396)
            .flat_map(|y| (100..200).map(move |x| (x, y)))
            .filter(|&(x, y)| red(x, y))
            .count();
        assert!(hits > 50, "red pixels at the position: {hits}");
        assert_eq!(
            dark_pixels(&img, 100..200, 400..440),
            0,
            "nothing below the baseline"
        );
    }

    #[test]
    fn multi_line_text_steps_down_by_the_line_spacing() {
        let mut doc = numbered_pdf(1);
        let style = TextStyle {
            size: 10.0,
            line_spacing: 2.0,
            ..Default::default()
        };
        doc.add_text(0, 100.0, 400.0, "AAAA\n\nBBBB", &style)
            .unwrap();
        let img = doc.render(0, 1.0).unwrap();
        // Lines sit on baselines y=400 and y=360 (rows 392 and 432); the blank line between keeps its slot.
        assert!(dark_pixels(&img, 100..130, 383..393) > 10, "first line");
        assert_eq!(dark_pixels(&img, 100..130, 396..402), 0, "blank line");
        assert!(dark_pixels(&img, 100..130, 423..433) > 10, "second line");
    }

    #[test]
    fn a_truetype_font_file_is_embedded() {
        let candidates = [
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/Library/Fonts/Arial.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ];
        let Some(path) = candidates
            .iter()
            .find(|p| std::path::Path::new(p).is_file())
        else {
            eprintln!("no system TrueType font; skipped");
            return;
        };
        let mut doc = numbered_pdf(1);
        let style = TextStyle {
            font: (*path).into(),
            ..Default::default()
        };
        doc.add_text(0, 100.0, 400.0, "Embedded", &style).unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        assert!(doc.page_text(0).unwrap().contains("Embedded"));
        assert!(dark_pixels(&doc.render(0, 1.0).unwrap(), 100..200, 380..395) > 20);
    }

    #[test]
    fn bad_text_requests_are_refused() {
        let mut doc = numbered_pdf(1);
        let ok = TextStyle::default();
        assert!(matches!(
            doc.add_text(5, 0.0, 0.0, "x", &ok),
            Err(Error::NoSuchPage { .. })
        ));
        let no_font = TextStyle {
            font: "/no/such/font.ttf".into(),
            ..ok.clone()
        };
        assert!(matches!(
            doc.add_text(0, 0.0, 0.0, "x", &no_font),
            Err(Error::BadStamp(_))
        ));
        let no_size = TextStyle { size: 0.0, ..ok };
        assert!(matches!(
            doc.add_text(0, 0.0, 0.0, "x", &no_size),
            Err(Error::BadStamp(_))
        ));
    }

    /// A 20x20 PNG: opaque black on the left half, fully transparent on the right.
    fn half_transparent_png() -> Vec<u8> {
        let img = image::RgbaImage::from_fn(20, 20, |x, _| {
            if x < 10 {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn png_transparency_composites_over_the_page() {
        let mut doc = numbered_pdf(1);
        let rect = Rect {
            left: 100.0,
            bottom: 300.0,
            right: 200.0,
            top: 400.0,
        };
        doc.add_image(0, rect, &half_transparent_png()).unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        let img = doc.render(0, 1.0).unwrap();
        // The rectangle covers x 100..200, rows 392-100=392..492 -> y 392..492.
        assert_eq!(
            img.get_pixel(120, 440).0,
            [0, 0, 0, 255],
            "opaque half is black"
        );
        assert_eq!(
            img.get_pixel(180, 440).0,
            [255, 255, 255, 255],
            "transparent half stays white"
        );
    }

    #[test]
    fn transparency_lets_existing_page_content_show_through() {
        let mut doc = numbered_pdf(1); // "Page 1" at (72, 700), 24 pt
        let rect = Rect {
            left: 60.0,
            bottom: 690.0,
            right: 160.0,
            top: 730.0,
        };
        let before = doc.render(0, 1.0).unwrap();
        // Right half transparent covers the right half of the text.
        doc.add_image(0, rect, &half_transparent_png()).unwrap();
        let after = doc.render(0, 1.0).unwrap();
        let region = |img: &image::RgbaImage| dark_pixels(img, 110..160, 62..102);
        assert_eq!(
            region(&before),
            region(&after),
            "text under the transparent half is intact"
        );
    }

    #[test]
    fn bad_image_requests_are_refused() {
        let mut doc = numbered_pdf(1);
        let rect = Rect {
            left: 0.0,
            bottom: 0.0,
            right: 10.0,
            top: 10.0,
        };
        assert!(matches!(
            doc.add_image(0, rect, b"not a png"),
            Err(Error::Image(_))
        ));
        let flat = Rect { top: 0.0, ..rect };
        assert!(matches!(
            doc.add_image(0, flat, &half_transparent_png()),
            Err(Error::BadStamp(_))
        ));
        assert!(matches!(
            doc.add_image(3, rect, &half_transparent_png()),
            Err(Error::NoSuchPage { .. })
        ));
    }
}
