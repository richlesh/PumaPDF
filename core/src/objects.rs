// SPDX-License-Identifier: AGPL-3.0-or-later
//! The things PumaPDF puts on a page, found again so they can be moved:
//! text added with [`Document::add_text`] and images (signatures).
//!
//! shortcut: a PDF does not record who made an object. Added text is told
//! apart by a fill alpha of 254/255, which cannot be seen; an added image by
//! a fully transparent rectangle of its size drawn right after it. Text and
//! signatures added by an earlier version have no such mark and are not found.

use crate::{Document, Rect, Result};
use pdfium_render::prelude::*;

/// Fill alpha that marks text added by PumaPDF.
pub(crate) const ADDED_TEXT_ALPHA: u8 = 254;
/// Fill alpha of the invisible rectangle that follows an added image.
pub(crate) const MARKER_ALPHA: u8 = 0;

/// The text of an added text item, as the Add Text dialog shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct TextInfo {
    /// The lines, top to bottom, joined with `\n`.
    pub text: String,
    pub size: f32,
    pub color: [u8; 3],
    /// The font's name as stored in the PDF, such as `Helvetica-Bold`.
    pub font: String,
}

/// One movable thing: a signature, or the lines of one added text.
#[derive(Debug, Clone, PartialEq)]
pub struct MovableItem {
    /// Indices of its page objects, in page order.
    pub members: Vec<usize>,
    /// Its box, in page space.
    pub rect: Rect,
}

impl Document {
    /// The movable things on `page`, bottom of the stacking order first.
    pub fn movable_items(&self, page: usize) -> Result<Vec<MovableItem>> {
        let p = self.page(page)?;
        let mut items: Vec<MovableItem> = Vec::new();
        // The text block being read: lines of added text that follow each
        // other, up to the transparent rectangle that ends the block.
        let mut block: Option<MovableItem> = None;
        let mut last_image: Option<(usize, Rect)> = None;
        let near = |a: &Rect, b: &Rect| {
            (a.left - b.left).abs() < 1.0
                && (a.right - b.right).abs() < 1.0
                && (a.bottom - b.bottom).abs() < 1.0
                && (a.top - b.top).abs() < 1.0
        };
        for (i, object) in p.objects().iter().enumerate() {
            let Ok(b) = object.bounds() else { continue };
            let rect = Rect::new(
                b.left().value,
                b.bottom().value,
                b.right().value,
                b.top().value,
            );
            let added_text = object.as_text_object().is_some()
                && object
                    .fill_color()
                    .is_ok_and(|c| c.alpha() == ADDED_TEXT_ALPHA);
            let marker = object.as_path_object().is_some_and(|path| {
                !path.is_stroked().unwrap_or(true)
                    && object.fill_color().is_ok_and(|c| c.alpha() == MARKER_ALPHA)
            });
            if added_text {
                match block.as_mut() {
                    Some(m) if i > 0 && m.members.last() == Some(&(i - 1)) => {
                        m.members.push(i);
                        m.rect = m.rect.union(&rect);
                    }
                    _ => {
                        items.extend(block.take());
                        block = Some(MovableItem {
                            members: vec![i],
                            rect,
                        });
                    }
                }
            } else if marker {
                if let Some(image) = last_image.filter(|(j, r)| *j + 1 == i && near(r, &rect)) {
                    items.push(MovableItem {
                        members: vec![image.0, i],
                        rect: image.1,
                    });
                } else if let Some(mut m) = block.take() {
                    if m.members.last() == Some(&(i - 1)) {
                        m.members.push(i);
                    }
                    items.push(m);
                }
            } else {
                // Anything else between lines ends a block (text added by
                // an earlier version has no closing rectangle).
                items.extend(block.take());
            }
            last_image = object.as_image_object().is_some().then_some((i, rect));
        }
        items.extend(block);
        items.sort_by_key(|m| m.members[0]);
        Ok(items)
    }

    /// The text, size, color and font of the text item made of `members`, or
    /// `None` when they are not text.
    pub fn text_info(&self, page: usize, members: &[usize]) -> Result<Option<TextInfo>> {
        let p = self.page(page)?;
        let mut lines: Vec<(f32, String)> = Vec::new();
        let (mut size, mut color, mut font) = (12.0, [0, 0, 0], String::new());
        for &i in members {
            let object = p.objects().get(i)?;
            if object.as_path_object().is_some() {
                continue; // the rectangle that ends the block
            }
            let Some(t) = object.as_text_object() else {
                return Ok(None);
            };
            let top = object.bounds().map(|b| b.top().value).unwrap_or(0.0);
            lines.push((top, t.text()));
            size = t.scaled_font_size().value;
            font = t.font().name();
            if let Ok(c) = object.fill_color() {
                color = [c.red(), c.green(), c.blue()];
            }
        }
        lines.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(Some(TextInfo {
            text: lines
                .into_iter()
                .map(|l| l.1)
                .collect::<Vec<_>>()
                .join("\n"),
            size,
            color,
            font,
        }))
    }

    /// The image of the image item made of `members`, as PNG, with its
    /// transparency; `None` when it has no image.
    ///
    /// PDFium can only give an image with its soft mask by rendering it,
    /// and that leaves the object's content broken (it is written with a
    /// wrong matrix on the next change). So the image is read from a
    /// throwaway copy of the document, and this one is not touched.
    pub fn image_png(&self, page: usize, members: &[usize]) -> Result<Option<Vec<u8>>> {
        let copy = Document::from_bytes(self.to_bytes()?, None)?;
        let p = copy.page(page)?;
        for &i in members {
            let object = p.objects().get(i)?;
            let Some(image) = object.as_image_object() else {
                continue;
            };
            let img = image.get_processed_image(copy.pdf())?;
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png)?;
            return Ok(Some(out.into_inner()));
        }
        Ok(None)
    }

    /// Delete the page objects `members` of `page`.
    pub fn remove_objects(&mut self, page: usize, members: &[usize]) -> Result<()> {
        let mut p = self.page(page)?;
        let mut sorted = members.to_vec();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        for i in sorted {
            p.objects_mut().remove_object_at_index(i)?;
        }
        p.regenerate_content()?;
        Ok(())
    }

    /// Move the page objects `members` of `page` by (`dx`, `dy`) points in
    /// page space.
    pub fn move_objects(&mut self, page: usize, members: &[usize], dx: f32, dy: f32) -> Result<()> {
        let mut p = self.page(page)?;
        for &i in members {
            let mut object = p.objects().get(i)?;
            object.translate(PdfPoints::new(dx), PdfPoints::new(dy))?;
        }
        p.regenerate_content()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::numbered_pdf;
    use crate::TextStyle;

    #[test]
    fn added_text_is_found_as_one_item_and_moves() {
        let mut doc = numbered_pdf(1);
        assert!(
            doc.movable_items(0).unwrap().is_empty(),
            "page text is not movable"
        );
        doc.add_text(0, 100.0, 400.0, "one\ntwo", &TextStyle::default())
            .unwrap();
        let doc2 = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        let items = doc2.movable_items(0).unwrap();
        assert_eq!(items.len(), 1, "both lines are one item");
        assert_eq!(items[0].members.len(), 3, "two lines and the end marker");
        let before = items[0].rect;
        let mut doc = doc2;
        doc.move_objects(0, &items[0].members, 50.0, -30.0).unwrap();
        let after = doc.movable_items(0).unwrap()[0].rect;
        assert!((after.left - before.left - 50.0).abs() < 0.5);
        assert!((after.bottom - before.bottom + 30.0).abs() < 0.5);
    }

    #[test]
    fn text_blocks_placed_together_stay_apart() {
        let mut doc = numbered_pdf(1);
        let style = TextStyle::default();
        doc.add_text(0, 100.0, 400.0, "first", &style).unwrap();
        doc.add_text(0, 100.0, 386.0, "second\nthird", &style)
            .unwrap();
        doc.add_text(0, 100.0, 200.0, "far", &style).unwrap();
        let items = doc.movable_items(0).unwrap();
        assert_eq!(items.len(), 3);
        // Move the far one onto the first: still three, also after a save.
        doc.move_objects(0, &items[2].members, 0.0, 200.0).unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        let items = doc.movable_items(0).unwrap();
        assert_eq!(items.len(), 3);
        let texts: Vec<String> = items
            .iter()
            .map(|m| doc.text_info(0, &m.members).unwrap().unwrap().text)
            .collect();
        assert_eq!(texts, ["first", "second\nthird", "far"]);
    }

    #[test]
    fn text_is_read_back_and_removed() {
        let mut doc = numbered_pdf(1);
        let style = TextStyle {
            font: "times-bold".into(),
            size: 18.0,
            color: [10, 20, 30],
            ..TextStyle::default()
        };
        doc.add_text(0, 100.0, 400.0, "one\ntwo", &style).unwrap();
        let items = doc.movable_items(0).unwrap();
        let info = doc.text_info(0, &items[0].members).unwrap().unwrap();
        assert_eq!(info.text, "one\ntwo");
        assert_eq!(info.color, [10, 20, 30]);
        assert!((info.size - 18.0).abs() < 0.1);
        assert!(info.font.to_lowercase().contains("times"), "{}", info.font);
        doc.remove_objects(0, &items[0].members).unwrap();
        assert!(doc.movable_items(0).unwrap().is_empty());
        assert!(doc.page_text(0).unwrap().contains("Page 1"));
    }

    #[test]
    fn original_images_are_not_movable() {
        let d = Document::open(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../demo/PurplePlatypus Demo.pdf"
        ));
        let Ok(d) = d else { return };
        for p in 0..d.page_count() {
            assert!(d.movable_items(p).unwrap().is_empty(), "page {p}");
        }
    }

    #[test]
    fn an_added_image_is_read_back_with_its_transparency() {
        let mut doc = numbered_pdf(1);
        let img = image::RgbaImage::from_fn(20, 10, |x, _| {
            image::Rgba([0, 0, 0, if x < 10 { 255 } else { 0 }])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        doc.add_image(0, Rect::new(100.0, 300.0, 200.0, 350.0), &out.into_inner())
            .unwrap();
        let items = doc.movable_items(0).unwrap();
        let png = doc.image_png(0, &items[0].members).unwrap().unwrap();
        assert_eq!(
            doc.movable_items(0).unwrap()[0].rect,
            items[0].rect,
            "reading the image leaves it where it was"
        );
        // Also after the next change is written and the file reopened.
        doc.add_text(0, 50.0, 50.0, "x", &TextStyle::default())
            .unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        assert!(doc
            .movable_items(0)
            .unwrap()
            .iter()
            .any(|m| m.rect == items[0].rect));
        let back = image::load_from_memory(&png).unwrap().into_rgba8();
        let (w, h) = back.dimensions();
        assert!(w > 0 && h > 0);
        assert_eq!(back.get_pixel(w / 4, h / 2).0[3], 255, "opaque half");
        assert_eq!(back.get_pixel(w * 3 / 4, h / 2).0[3], 0, "transparent half");
    }

    #[test]
    fn images_move() {
        let mut doc = numbered_pdf(1);
        let png = {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                4,
                2,
                image::Rgba([0, 0, 0, 255]),
            ))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
            out.into_inner()
        };
        doc.add_image(0, Rect::new(100.0, 300.0, 200.0, 350.0), &png)
            .unwrap();
        let mut doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        let items = doc.movable_items(0).unwrap();
        assert_eq!(items.len(), 1, "the mark survives a save");
        doc.move_objects(0, &items[0].members, 10.0, 20.0).unwrap();
        let r = doc.movable_items(0).unwrap()[0].rect;
        assert!((r.left - 110.0).abs() < 0.5 && (r.bottom - 320.0).abs() < 0.5);
    }
}
