// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mapping between PDF page space and the page as it is shown.
//!
//! PDF content (text boxes, annotations, redaction areas, stamps) lives in
//! page space: points, origin at the bottom left of the unrotated page, and
//! possibly offset by the media box. The page is shown rotated by its
//! `/Rotate` entry, with the origin at the top left. [`PageTransform`] maps
//! between the two using PDFium's own conversion, so it agrees with what
//! [`Document::render`] draws.

use crate::{Document, Rect, Result};
use pdfium_render::prelude::*;

/// Pixels per point used to sample PDFium's conversion; 1/64 point precision.
const SAMPLE_SCALE: f32 = 64.0;

/// An affine map from page space to view space (points from the top left
/// of the displayed page): `view = (a*x + c*y + e, b*x + d*y + f)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageTransform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl PageTransform {
    /// The map for an unrotated page `height` points tall with its media box
    /// at the origin.
    pub fn upright(height: f32) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: -1.0,
            e: 0.0,
            f: height,
        }
    }

    /// A page-space point in view space.
    pub fn to_view(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// A view-space point in page space.
    pub fn to_page(&self, vx: f32, vy: f32) -> (f32, f32) {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < f32::EPSILON {
            return (vx, vy);
        }
        let (x, y) = (vx - self.e, vy - self.f);
        (
            (self.d * x - self.c * y) / det,
            (self.a * y - self.b * x) / det,
        )
    }

    /// A page-space rectangle as a view-space box `(left, top, width, height)`.
    pub fn rect_to_view(&self, r: Rect) -> (f32, f32, f32, f32) {
        let corners = [
            self.to_view(r.left, r.bottom),
            self.to_view(r.right, r.bottom),
            self.to_view(r.left, r.top),
            self.to_view(r.right, r.top),
        ];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in corners {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        (x0, y0, x1 - x0, y1 - y0)
    }

    /// The page-space rectangle covering the view-space box between two
    /// corners, in any order.
    pub fn rect_from_view(&self, (ax, ay): (f32, f32), (bx, by): (f32, f32)) -> Rect {
        let p = self.to_page(ax, ay);
        let q = self.to_page(bx, by);
        let r = self.to_page(ax, by);
        let s = self.to_page(bx, ay);
        let xs = [p.0, q.0, r.0, s.0];
        let ys = [p.1, q.1, r.1, s.1];
        let min = |v: [f32; 4]| v.iter().copied().fold(f32::MAX, f32::min);
        let max = |v: [f32; 4]| v.iter().copied().fold(f32::MIN, f32::max);
        Rect::new(min(xs), min(ys), max(xs), max(ys))
    }

    /// How many quarter turns the view is rotated from page space (0 to 3).
    pub fn quarter_turns(&self) -> u8 {
        match (self.a.round() as i32, self.b.round() as i32) {
            (1, 0) => 0,
            (0, 1) => 1,
            (-1, 0) => 2,
            _ => 3,
        }
    }
}

impl Document {
    /// The map from page space to the displayed page for `page`.
    pub fn page_transform(&self, page: usize) -> Result<PageTransform> {
        let p = self.page(page)?;
        let config = PdfRenderConfig::new().scale_page_by_factor(SAMPLE_SCALE);
        let dev = |x: f32, y: f32| -> Result<(f32, f32)> {
            let (dx, dy) = p.points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &config)?;
            Ok((dx as f32 / SAMPLE_SCALE, dy as f32 / SAMPLE_SCALE))
        };
        // Sample far apart so the rounding to whole pixels stays small.
        const STEP: f32 = 1000.0;
        let o = dev(0.0, 0.0)?;
        let x = dev(STEP, 0.0)?;
        let y = dev(0.0, STEP)?;
        let snap = |v: f32| {
            let r = v.round();
            if (v - r).abs() < 0.01 {
                r
            } else {
                v
            }
        };
        Ok(PageTransform {
            a: snap((x.0 - o.0) / STEP),
            b: snap((x.1 - o.1) / STEP),
            c: snap((y.0 - o.0) / STEP),
            d: snap((y.1 - o.1) / STEP),
            e: o.0,
            f: o.1,
        })
    }

    /// A page's `/Rotate` in quarter turns clockwise (0 to 3).
    pub fn rotation(&self, page: usize) -> Result<u8> {
        Ok(match self.page(page)?.rotation()? {
            PdfPageRenderRotation::None => 0,
            PdfPageRenderRotation::Degrees90 => 1,
            PdfPageRenderRotation::Degrees180 => 2,
            PdfPageRenderRotation::Degrees270 => 3,
        })
    }

    /// Turn each of `pages` by `quarter_turns` clockwise (negative turns
    /// counter-clockwise). Only the page's `/Rotate` changes; its content and
    /// anything placed on it turn with it.
    pub fn rotate_pages(&mut self, pages: &[usize], quarter_turns: i32) -> Result<()> {
        for &page in pages {
            let now = self.rotation(page)? as i32;
            self.set_rotation(page, (now + quarter_turns).rem_euclid(4) as u8)?;
        }
        Ok(())
    }

    /// Set a page's `/Rotate` in quarter turns clockwise (tests and tools).
    pub fn set_rotation(&mut self, page: usize, quarter_turns: u8) -> Result<()> {
        let mut p = self.page(page)?;
        p.set_rotation(match quarter_turns % 4 {
            0 => PdfPageRenderRotation::None,
            1 => PdfPageRenderRotation::Degrees90,
            2 => PdfPageRenderRotation::Degrees180,
            _ => PdfPageRenderRotation::Degrees270,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_rotate_both_ways_and_survive_a_save() {
        let mut doc = crate::document::testing::numbered_pdf(3);
        doc.rotate_pages(&[0, 2], 1).unwrap();
        assert_eq!(doc.rotation(0).unwrap(), 1);
        assert_eq!(doc.rotation(1).unwrap(), 0);
        assert_eq!(doc.page_size(0).unwrap(), (792.0, 612.0), "shown landscape");
        doc.rotate_pages(&[0], -1).unwrap();
        doc.rotate_pages(&[2], -2).unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        assert_eq!(doc.rotation(0).unwrap(), 0);
        assert_eq!(
            doc.rotation(2).unwrap(),
            3,
            "counter-clockwise past zero wraps"
        );
    }
    use crate::document::testing::{pdf_with, Item};

    fn doc_with_square() -> Document {
        // A black 20 x 20 pt square with its bottom-left corner at (100, 600).
        let black = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([0, 0, 0, 255]),
        ));
        pdf_with(vec![vec![Item::Image {
            x: 100.0,
            y: 600.0,
            w: 20.0,
            h: 20.0,
            image: black,
        }]])
    }

    #[test]
    fn an_upright_page_flips_y() {
        let doc = doc_with_square();
        let t = doc.page_transform(0).unwrap();
        assert_eq!(t, PageTransform::upright(792.0));
        assert_eq!(t.to_view(72.0, 700.0), (72.0, 92.0));
        assert_eq!(t.to_page(72.0, 92.0), (72.0, 700.0));
        assert_eq!(t.quarter_turns(), 0);
    }

    #[test]
    fn rotated_pages_map_to_where_the_content_is_drawn() {
        for turns in 0..4u8 {
            let mut doc = doc_with_square();
            doc.set_rotation(0, turns).unwrap();
            let t = doc.page_transform(0).unwrap();
            assert_eq!(t.quarter_turns(), turns);
            let (vx, vy, w, h) = t.rect_to_view(Rect::new(100.0, 600.0, 120.0, 620.0));
            assert!(
                (w - 20.0).abs() < 0.1 && (h - 20.0).abs() < 0.1,
                "{turns}: {w}x{h}"
            );
            let img = doc.render(0, 1.0).unwrap();
            let (cx, cy) = ((vx + w / 2.0) as u32, (vy + h / 2.0) as u32);
            assert_eq!(
                img.get_pixel(cx, cy).0[0],
                0,
                "{turns}: square at ({cx},{cy})"
            );
            let (ox, oy) = ((vx + w + 10.0) as u32, (vy + h + 10.0) as u32);
            assert_eq!(img.get_pixel(ox, oy).0[0], 255, "{turns}: white outside");
            // And back.
            let r = t.rect_from_view((vx, vy), (vx + w, vy + h));
            assert!(
                (r.left - 100.0).abs() < 0.1 && (r.top - 620.0).abs() < 0.1,
                "{turns}: {r:?}"
            );
        }
    }
}
