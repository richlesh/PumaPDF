// SPDX-License-Identifier: AGPL-3.0-or-later
//! An open PDF: rendering, PNG export, and page removal and extraction.

use crate::{engine, Error, Result};
use image::RgbaImage;
use pdfium_render::prelude::*;
use std::path::{Path, PathBuf};

/// PDF user space has 72 points per inch.
pub const POINTS_PER_INCH: f32 = 72.0;

/// An open PDF document. The whole file is read into memory, so saving over
/// the file it came from is safe.
pub struct Document {
    doc: PdfDocument<'static>,
}

impl Document {
    /// Open the PDF at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_password(path, None)
    }

    /// Open an encrypted PDF.
    pub fn open_with_password(path: impl AsRef<Path>, password: Option<&str>) -> Result<Self> {
        Self::from_bytes(std::fs::read(path)?, password)
    }

    /// Open a PDF held in memory.
    pub fn from_bytes(bytes: Vec<u8>, password: Option<&str>) -> Result<Self> {
        let doc = engine::pdfium()?.load_pdf_from_byte_vec(bytes, password)?;
        Ok(Self { doc })
    }

    /// A new document with no pages.
    pub fn new_empty() -> Result<Self> {
        Ok(Self {
            doc: engine::pdfium()?.create_new_pdf()?,
        })
    }

    /// The underlying `pdfium-render` document, for features built on top.
    pub fn pdf(&self) -> &PdfDocument<'static> {
        &self.doc
    }

    /// Mutable access to the underlying document.
    pub fn pdf_mut(&mut self) -> &mut PdfDocument<'static> {
        &mut self.doc
    }

    pub fn page_count(&self) -> usize {
        self.doc.pages().len().max(0) as usize
    }

    pub(crate) fn check_page(&self, page: usize) -> Result<PdfPageIndex> {
        let count = self.page_count();
        if page >= count {
            return Err(Error::NoSuchPage {
                page: page + 1,
                count,
            });
        }
        Ok(page as PdfPageIndex)
    }

    pub(crate) fn page(&self, page: usize) -> Result<PdfPage<'static>> {
        Ok(self.doc.pages().get(self.check_page(page)?)?)
    }

    /// The page's displayed width and height in points, after rotation.
    pub fn page_size(&self, page: usize) -> Result<(f32, f32)> {
        let p = self.page(page)?;
        Ok((p.width().value, p.height().value))
    }

    /// Render a page at `scale` pixels per point (1.0 is 72 DPI), including
    /// annotations and form fields, on a white background.
    pub fn render(&self, page: usize, scale: f32) -> Result<RgbaImage> {
        let p = self.page(page)?;
        let config = PdfRenderConfig::new()
            .scale_page_by_factor(scale)
            .set_clear_color(PdfColor::WHITE)
            .render_form_data(true)
            .render_annotations(true);
        let image = p.render_with_config(&config)?.as_image()?.into_rgba8();
        Ok(image)
    }

    /// Render a page at `dpi` dots per inch.
    pub fn render_dpi(&self, page: usize, dpi: f32) -> Result<RgbaImage> {
        self.render(page, dpi / POINTS_PER_INCH)
    }

    /// The text of a page, in PDFium's reading order.
    pub fn page_text(&self, page: usize) -> Result<String> {
        Ok(self.page(page)?.text()?.all())
    }

    /// Render `pages` at `dpi` into `dir` as `<stem>-p001.png`, … and return
    /// the files written.
    pub fn export_png(
        &self,
        pages: &[usize],
        dpi: f32,
        dir: impl AsRef<Path>,
        stem: &str,
    ) -> Result<Vec<PathBuf>> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let width = number_width(self.page_count());
        let mut written = Vec::with_capacity(pages.len());
        for &page in pages {
            let img = self.render_dpi(page, dpi)?;
            let path = dir.join(format!("{stem}-p{:0width$}.png", page + 1));
            img.save_with_format(&path, image::ImageFormat::Png)?;
            written.push(path);
        }
        Ok(written)
    }

    /// Delete `pages` (zero-based, any order, duplicates ignored).
    /// Removing every page is refused, since a PDF needs at least one.
    pub fn remove_pages(&mut self, pages: &[usize]) -> Result<()> {
        let mut pages = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        for &p in &pages {
            self.check_page(p)?;
        }
        if pages.len() >= self.page_count() {
            return Err(Error::WouldBeEmpty);
        }
        for &p in pages.iter().rev() {
            self.doc.pages().get(p as PdfPageIndex)?.delete()?;
        }
        Ok(())
    }

    /// A new document holding copies of `pages`, in the order given.
    pub fn extract_pages(&self, pages: &[usize]) -> Result<Document> {
        let mut out = Document::new_empty()?;
        for (dest, &p) in pages.iter().enumerate() {
            let src = self.check_page(p)?;
            out.doc
                .pages_mut()
                .copy_page_from_document(&self.doc, src, dest as PdfPageIndex)?;
        }
        Ok(out)
    }

    /// Write each group of pages to its own file in `dir`, named
    /// `<stem>-part01.pdf`, …, and return the files written.
    pub fn split(
        &self,
        groups: &[Vec<usize>],
        dir: impl AsRef<Path>,
        stem: &str,
    ) -> Result<Vec<PathBuf>> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let width = groups.len().max(1).to_string().len().max(2);
        let mut written = Vec::with_capacity(groups.len());
        for (i, group) in groups.iter().enumerate() {
            let path = dir.join(format!("{stem}-part{:0width$}.pdf", i + 1));
            self.extract_pages(group)?.save(&path)?;
            written.push(path);
        }
        Ok(written)
    }

    /// Write the document to `path`, replacing any file there. The new file
    /// is written beside the old one first, so a failed save leaves it intact.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let bytes = self.to_bytes()?;
        let tmp = path.with_extension("pdf.pumapdf-tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })?;
        Ok(())
    }

    /// The document as PDF bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(self.doc.save_to_bytes()?)
    }
}

/// Digits needed to number `count` items, at least 3 (`p001`).
fn number_width(count: usize) -> usize {
    count.max(1).to_string().len().max(3)
}

/// Test helpers shared by this crate's tests and the other crates' tests.
pub mod testing {
    use super::*;

    /// A Letter-size document whose page `n` (one-based) shows "Page n".
    pub fn numbered_pdf(pages: usize) -> Document {
        let mut doc = Document::new_empty().expect("PDFium");
        let font = doc.doc.fonts_mut().helvetica();
        for n in 1..=pages {
            let mut page = doc
                .doc
                .pages_mut()
                .create_page_at_end(PdfPagePaperSize::from_points(
                    PdfPoints::new(612.0),
                    PdfPoints::new(792.0),
                ))
                .expect("page");
            page.objects_mut()
                .create_text_object(
                    PdfPoints::new(72.0),
                    PdfPoints::new(700.0),
                    format!("Page {n}"),
                    font,
                    PdfPoints::new(24.0),
                )
                .expect("text");
        }
        doc
    }

    /// One thing to draw on a page of [`pdf_with`].
    pub enum Item {
        Text {
            x: f32,
            y: f32,
            size: f32,
            text: String,
            bold: bool,
            italic: bool,
        },
        /// An image scaled to `w` x `h` points with its corner at `x`, `y`.
        Image {
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            image: image::DynamicImage,
        },
    }

    impl Item {
        /// Regular Helvetica text with its baseline at `y`.
        pub fn text(x: f32, y: f32, size: f32, text: &str) -> Item {
            Item::Text {
                x,
                y,
                size,
                text: text.into(),
                bold: false,
                italic: false,
            }
        }

        pub fn bold(self) -> Item {
            match self {
                Item::Text {
                    x,
                    y,
                    size,
                    text,
                    italic,
                    ..
                } => Item::Text {
                    x,
                    y,
                    size,
                    text,
                    bold: true,
                    italic,
                },
                other => other,
            }
        }

        pub fn italic(self) -> Item {
            match self {
                Item::Text {
                    x,
                    y,
                    size,
                    text,
                    bold,
                    ..
                } => Item::Text {
                    x,
                    y,
                    size,
                    text,
                    bold,
                    italic: true,
                },
                other => other,
            }
        }
    }

    /// A Letter-size document with one page per entry, each drawing its items.
    pub fn pdf_with(pages: Vec<Vec<Item>>) -> Document {
        let mut doc = Document::new_empty().expect("PDFium");
        let regular = doc.doc.fonts_mut().helvetica();
        let bold = doc.doc.fonts_mut().helvetica_bold();
        let italic = doc.doc.fonts_mut().helvetica_oblique();
        let bold_italic = doc.doc.fonts_mut().helvetica_bold_oblique();
        for items in pages {
            let mut page = doc
                .doc
                .pages_mut()
                .create_page_at_end(PdfPagePaperSize::from_points(
                    PdfPoints::new(612.0),
                    PdfPoints::new(792.0),
                ))
                .expect("page");
            for item in items {
                match item {
                    Item::Text {
                        x,
                        y,
                        size,
                        text,
                        bold: b,
                        italic: i,
                    } => {
                        let font = match (b, i) {
                            (false, false) => regular,
                            (true, false) => bold,
                            (false, true) => italic,
                            (true, true) => bold_italic,
                        };
                        page.objects_mut()
                            .create_text_object(
                                PdfPoints::new(x),
                                PdfPoints::new(y),
                                text,
                                font,
                                PdfPoints::new(size),
                            )
                            .expect("text");
                    }
                    Item::Image { x, y, w, h, image } => {
                        page.objects_mut()
                            .create_image_object(
                                PdfPoints::new(x),
                                PdfPoints::new(y),
                                &image,
                                Some(PdfPoints::new(w)),
                                Some(PdfPoints::new(h)),
                            )
                            .expect("image");
                    }
                }
            }
        }
        doc
    }

    /// The "Page n" numbers of each page, in order.
    pub fn page_numbers(doc: &Document) -> Vec<usize> {
        (0..doc.page_count())
            .map(|i| {
                let text = doc.page_text(i).unwrap();
                text.trim()
                    .strip_prefix("Page ")
                    .and_then(|n| n.trim().parse().ok())
                    .unwrap_or_else(|| panic!("page {i} text {text:?}"))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn a_saved_document_reopens_with_its_pages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        numbered_pdf(3).save(&path).unwrap();
        let doc = Document::open(&path).unwrap();
        assert_eq!(doc.page_count(), 3);
        assert_eq!(page_numbers(&doc), vec![1, 2, 3]);
        let (w, h) = doc.page_size(0).unwrap();
        assert!(
            (w - 612.0).abs() < 1.0 && (h - 792.0).abs() < 1.0,
            "{w}x{h}"
        );
    }

    #[test]
    fn rendering_scales_with_dpi_and_draws_the_text() {
        let doc = numbered_pdf(1);
        let img = doc.render_dpi(0, 144.0).unwrap();
        assert_eq!((img.width(), img.height()), (1224, 1584));
        assert_eq!(img.get_pixel(5, 5).0, [255, 255, 255, 255], "white page");
        let dark = img.pixels().filter(|p| p.0[0] < 128).count();
        assert!(dark > 100, "the text is drawn ({dark} dark pixels)");
    }

    #[test]
    fn png_export_writes_one_file_per_page() {
        let dir = tempfile::tempdir().unwrap();
        let doc = numbered_pdf(3);
        let files = doc.export_png(&[0, 2], 72.0, dir.path(), "doc").unwrap();
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["doc-p001.png", "doc-p003.png"]);
        let img = image::open(&files[1]).unwrap();
        assert_eq!((img.width(), img.height()), (612, 792));
    }

    #[test]
    fn removing_pages_keeps_the_rest_in_order() {
        let mut doc = numbered_pdf(5);
        doc.remove_pages(&[3, 0, 3]).unwrap();
        assert_eq!(page_numbers(&doc), vec![2, 3, 5]);
        let reopened = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        assert_eq!(page_numbers(&reopened), vec![2, 3, 5]);
    }

    #[test]
    fn removing_every_page_or_a_missing_page_is_refused() {
        let mut doc = numbered_pdf(2);
        assert!(matches!(
            doc.remove_pages(&[0, 1]),
            Err(Error::WouldBeEmpty)
        ));
        assert!(matches!(
            doc.remove_pages(&[2]),
            Err(Error::NoSuchPage { page: 3, count: 2 })
        ));
        assert_eq!(doc.page_count(), 2);
    }

    #[test]
    fn extracting_pages_keeps_the_given_order() {
        let doc = numbered_pdf(4);
        let out = doc.extract_pages(&[3, 0, 0]).unwrap();
        assert_eq!(page_numbers(&out), vec![4, 1, 1]);
        assert_eq!(doc.page_count(), 4, "the source is unchanged");
    }

    #[test]
    fn split_writes_one_file_per_group() {
        let dir = tempfile::tempdir().unwrap();
        let doc = numbered_pdf(5);
        let files = doc
            .split(&crate::split_every(5, 2), dir.path(), "book")
            .unwrap();
        assert_eq!(files.len(), 3);
        assert!(files[0].ends_with("book-part01.pdf"));
        let parts: Vec<_> = files
            .iter()
            .map(|f| page_numbers(&Document::open(f).unwrap()))
            .collect();
        assert_eq!(parts, vec![vec![1, 2], vec![3, 4], vec![5]]);
    }

    #[test]
    fn saving_over_the_source_file_works() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.pdf");
        numbered_pdf(3).save(&path).unwrap();
        let mut doc = Document::open(&path).unwrap();
        doc.remove_pages(&[1]).unwrap();
        doc.save(&path).unwrap();
        assert_eq!(page_numbers(&Document::open(&path).unwrap()), vec![1, 3]);
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temp file left"
        );
    }
}
