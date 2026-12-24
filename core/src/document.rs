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
        self.export_images(pages, dpi, dir, stem, ExportFormat::Png)
    }

    /// Render `pages` at `dpi` into `dir` as `<stem>-p001.<ext>`, … in
    /// `format`, and return the files written.
    pub fn export_images(
        &self,
        pages: &[usize],
        dpi: f32,
        dir: impl AsRef<Path>,
        stem: &str,
        format: ExportFormat,
    ) -> Result<Vec<PathBuf>> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        let width = number_width(self.page_count());
        let mut written = Vec::with_capacity(pages.len());
        for &page in pages {
            let img = self.render_dpi(page, dpi)?;
            let path = dir.join(format!(
                "{stem}-p{:0width$}.{}",
                page + 1,
                format.extension()
            ));
            format.write(&img, &path)?;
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

    /// Insert copies of every page of `other` before page `at` (zero-based;
    /// `at == page_count()` appends). Returns how many pages were added.
    pub fn insert_document(&mut self, at: usize, other: &Document) -> Result<usize> {
        let n = other.page_count();
        if n == 0 {
            return Ok(0);
        }
        let at = at.min(self.page_count()) as PdfPageIndex;
        self.doc.pages_mut().copy_page_range_from_document(
            &other.doc,
            0..=(n - 1) as PdfPageIndex,
            at,
        )?;
        Ok(n)
    }

    /// Insert a new page before page `at` holding `image`, scaled to fill a
    /// page of `size` (width and height in points).
    pub fn insert_image_page(
        &mut self,
        at: usize,
        image: &image::DynamicImage,
        size: (f32, f32),
    ) -> Result<()> {
        let (w, h) = size;
        if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
            return Err(Error::Pdf(PdfiumError::ImageSizeOutOfBounds));
        }
        let at = at.min(self.page_count()) as PdfPageIndex;
        let mut page = self.doc.pages_mut().create_page_at_index(
            PdfPagePaperSize::Custom(PdfPoints::new(w), PdfPoints::new(h)),
            at,
        )?;
        let object = PdfPageImageObject::new_with_size(
            &self.doc,
            image,
            PdfPoints::new(w),
            PdfPoints::new(h),
        )?;
        page.objects_mut().add_image_object(object)?;
        page.regenerate_content()?;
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

/// Image formats pages can be exported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Png,
    Jpeg,
    Tiff,
    /// macOS only (written by the system's `sips`).
    Heic,
    /// JPEG 2000; macOS only (written by the system's `sips`).
    Jpeg2000,
}

/// JPEG quality for exported pages (1-100).
const JPEG_QUALITY: u8 = 90;

impl ExportFormat {
    /// Every format, in menu (alphabetical) order.
    pub const ALL: [ExportFormat; 5] = [
        ExportFormat::Heic,
        ExportFormat::Jpeg,
        ExportFormat::Jpeg2000,
        ExportFormat::Png,
        ExportFormat::Tiff,
    ];

    /// The formats this platform can write.
    pub fn available() -> Vec<ExportFormat> {
        Self::ALL
            .into_iter()
            .filter(|f| !f.needs_sips() || cfg!(target_os = "macos"))
            .collect()
    }

    fn needs_sips(self) -> bool {
        matches!(self, ExportFormat::Heic | ExportFormat::Jpeg2000)
    }

    pub fn name(self) -> &'static str {
        match self {
            ExportFormat::Png => "PNG",
            ExportFormat::Jpeg => "JPEG",
            ExportFormat::Tiff => "TIFF",
            ExportFormat::Heic => "HEIC",
            ExportFormat::Jpeg2000 => "JPEG 2000",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Png => "png",
            ExportFormat::Jpeg => "jpg",
            ExportFormat::Tiff => "tif",
            ExportFormat::Heic => "heic",
            ExportFormat::Jpeg2000 => "jp2",
        }
    }

    /// The format with this name (as [`name`](Self::name), or an extension).
    pub fn from_name(s: &str) -> Option<ExportFormat> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|f| {
            f.name().eq_ignore_ascii_case(&s)
                || f.extension() == s
                || (s == "jpeg" && *f == ExportFormat::Jpeg)
                || (s == "tiff" && *f == ExportFormat::Tiff)
                || (s == "jpeg2000" && *f == ExportFormat::Jpeg2000)
        })
    }

    fn write(self, img: &RgbaImage, path: &Path) -> Result<()> {
        match self {
            ExportFormat::Png => img.save_with_format(path, image::ImageFormat::Png)?,
            ExportFormat::Tiff => img.save_with_format(path, image::ImageFormat::Tiff)?,
            ExportFormat::Jpeg => {
                // JPEG has no alpha; pages are opaque anyway.
                let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
                let file = std::io::BufWriter::new(std::fs::File::create(path)?);
                image::codecs::jpeg::JpegEncoder::new_with_quality(file, JPEG_QUALITY)
                    .encode_image(&rgb)?;
            }
            ExportFormat::Heic | ExportFormat::Jpeg2000 => sips_write(img, path, self)?,
        }
        Ok(())
    }
}

/// Write `img` to `path` through a PNG and macOS's `sips`.
#[cfg(target_os = "macos")]
fn sips_write(img: &RgbaImage, path: &Path, format: ExportFormat) -> Result<()> {
    let tmp = path.with_extension("pumapdf-tmp.png");
    image::DynamicImage::ImageRgba8(img.clone())
        .to_rgb8()
        .save_with_format(&tmp, image::ImageFormat::Png)?;
    let kind = if format == ExportFormat::Heic {
        "heic"
    } else {
        "jp2"
    };
    let out = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", kind])
        .arg(&tmp)
        .arg("--out")
        .arg(path)
        .output();
    let _ = std::fs::remove_file(&tmp);
    match out {
        Ok(o) if o.status.success() && path.exists() => Ok(()),
        Ok(o) => Err(Error::Io(std::io::Error::other(format!(
            "macOS could not write {}: {}",
            format.name(),
            String::from_utf8_lossy(&o.stderr).trim()
        )))),
        Err(e) => Err(Error::Io(e)),
    }
}

#[cfg(not(target_os = "macos"))]
fn sips_write(_img: &RgbaImage, _path: &Path, format: ExportFormat) -> Result<()> {
    Err(Error::Io(std::io::Error::other(format!(
        "{} export is only available on macOS",
        format.name()
    ))))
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
        /// A straight stroked line, `width` points thick.
        Line {
            x1: f32,
            y1: f32,
            x2: f32,
            y2: f32,
            width: f32,
        },
        /// A stroked, unfilled rectangle with its bottom-left corner at `x`, `y`.
        Rect { x: f32, y: f32, w: f32, h: f32 },
    }

    impl Item {
        pub fn line(x1: f32, y1: f32, x2: f32, y2: f32, width: f32) -> Item {
            Item::Line {
                x1,
                y1,
                x2,
                y2,
                width,
            }
        }

        pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Item {
            Item::Rect { x, y, w, h }
        }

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
                    Item::Line {
                        x1,
                        y1,
                        x2,
                        y2,
                        width,
                    } => {
                        let path = PdfPagePathObject::new_line(
                            &doc.doc,
                            PdfPoints::new(x1),
                            PdfPoints::new(y1),
                            PdfPoints::new(x2),
                            PdfPoints::new(y2),
                            PdfColor::BLACK,
                            PdfPoints::new(width),
                        )
                        .expect("line");
                        page.objects_mut().add_path_object(path).expect("line");
                    }
                    Item::Rect { x, y, w, h } => {
                        let path = PdfPagePathObject::new_rect(
                            &doc.doc,
                            PdfRect::new_from_values(y, x, y + h, x + w),
                            Some(PdfColor::BLACK),
                            Some(PdfPoints::new(1.0)),
                            None,
                        )
                        .expect("rect");
                        page.objects_mut().add_path_object(path).expect("rect");
                    }
                }
            }
        }
        doc
    }

    /// A hand-written two-page PDF with an AcroForm, for tests (PDFium cannot
    /// create fields). Page 1 holds a text field `name` ("Ada"), a checkbox
    /// `agree` (off), a combo box `country`, a radio group `size` and a
    /// read-only text field `ro`. Page 2 holds a list box `color`, a
    /// signature field `sig` and a push button `go`. Fields have no
    /// appearance streams except the checkbox and radio states, so filling
    /// them exercises appearance regeneration.
    pub fn form_pdf_bytes() -> Vec<u8> {
        let objs: Vec<String> = vec![
            // 1 catalog
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 13 0 R 14 0 R] /DR << /Font << /Helv 4 0 R /ZaDb 17 0 R >> >> /DA (/Helv 0 Tf 0 g) >> >>".into(),
            "<< /Type /Pages /Kids [3 0 R 11 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /Helv 4 0 R >> >> /Annots [5 0 R 6 0 R 7 0 R 8 0 R 18 0 R 19 0 R 9 0 R] >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
            // 5 text
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /V (Ada) /DA (/Helv 12 Tf 0 g) /Rect [72 700 272 720] /F 4 /P 3 0 R >>".into(),
            // 6 checkbox
            "<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /V /Off /AS /Off /Rect [72 650 92 670] /F 4 /P 3 0 R /MK << /CA (4) >> /DA (/ZaDb 0 Tf 0 g) /AP << /N << /Yes 20 0 R /Off 21 0 R >> >> >>".into(),
            // 7 combo
            "<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (country) /Opt [(Canada) (France) (Japan)] /DA (/Helv 12 Tf 0 g) /Rect [72 600 272 620] /F 4 /P 3 0 R >>".into(),
            // 8 radio parent with kids 18, 19
            "<< /FT /Btn /Ff 32768 /T (size) /V /Off /Kids [18 0 R 19 0 R] >>".into(),
            // 9 read-only text
            "<< /Type /Annot /Subtype /Widget /FT /Tx /Ff 1 /T (ro) /V (fixed) /DA (/Helv 12 Tf 0 g) /Rect [72 500 272 520] /F 4 /P 3 0 R >>".into(),
            // 10 list box (on page 2)
            "<< /Type /Annot /Subtype /Widget /FT /Ch /T (color) /Opt [(Red) (Green) (Blue)] /DA (/Helv 12 Tf 0 g) /Rect [72 600 172 660] /F 4 /P 11 0 R >>".into(),
            // 11 page 2
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /Helv 4 0 R >> >> /Annots [10 0 R 13 0 R 14 0 R] >>".into(),
            "<< >>".into(),
            // 13 signature
            "<< /Type /Annot /Subtype /Widget /FT /Sig /T (sig) /Rect [72 500 272 540] /F 4 /P 11 0 R >>".into(),
            // 14 push button
            "<< /Type /Annot /Subtype /Widget /FT /Btn /Ff 65536 /T (go) /Rect [72 450 172 480] /F 4 /P 11 0 R /MK << /CA (Go) >> /DA (/Helv 12 Tf 0 g) >>".into(),
            "<< >>".into(),
            "<< >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /ZapfDingbats >>".into(),
            // 18, 19 radio kids
            "<< /Type /Annot /Subtype /Widget /Parent 8 0 R /AS /Off /Rect [72 550 92 570] /F 4 /P 3 0 R /MK << /CA (l) >> /DA (/ZaDb 0 Tf 0 g) /AP << /N << /small 20 0 R /Off 21 0 R >> >> >>".into(),
            "<< /Type /Annot /Subtype /Widget /Parent 8 0 R /AS /Off /Rect [112 550 132 570] /F 4 /P 3 0 R /MK << /CA (l) >> /DA (/ZaDb 0 Tf 0 g) /AP << /N << /large 20 0 R /Off 21 0 R >> >> >>".into(),
            // 20 on appearance (filled box), 21 off
            "STREAM<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] >>|0 g 4 4 12 12 re f".into(),
            "STREAM<< /Type /XObject /Subtype /Form /BBox [0 0 20 20] >>|".into(),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n", i + 1).bytes());
            if let Some(rest) = o.strip_prefix("STREAM") {
                let (dict, data) = rest.split_once('|').unwrap();
                let dict = dict.trim_end_matches(">>").to_string();
                out.extend(
                    format!(
                        "{dict} /Length {} >>\nstream\n{data}\nendstream",
                        data.len()
                    )
                    .bytes(),
                );
            } else {
                out.extend(o.bytes());
            }
            out.extend(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for off in offsets {
            out.extend(format!("{off:010} 00000 n \n").bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .bytes(),
        );
        out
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

    #[test]
    fn pages_export_in_each_available_format() {
        let doc = testing::numbered_pdf(2);
        let dir = tempfile::tempdir().unwrap();
        for format in ExportFormat::available() {
            let files = doc
                .export_images(&[1], 36.0, dir.path(), "doc", format)
                .unwrap_or_else(|e| panic!("{format:?}: {e}"));
            let name = format!("doc-p002.{}", format.extension());
            assert_eq!(files, [dir.path().join(&name)]);
            let bytes = std::fs::read(&files[0]).unwrap();
            assert!(bytes.len() > 100, "{name} is written");
            if let Ok(img) = image::load_from_memory(&bytes) {
                assert_eq!(img.width(), 306, "{name}: half of 612 pt at 36 dpi");
            }
        }
        assert_eq!(ExportFormat::from_name("jpeg"), Some(ExportFormat::Jpeg));
        assert_eq!(
            ExportFormat::from_name("JPEG 2000"),
            Some(ExportFormat::Jpeg2000)
        );
        assert_eq!(ExportFormat::from_name("gif"), None);
    }

    #[test]
    fn pages_and_images_are_inserted_where_asked() {
        let mut doc = Document::new_empty().unwrap();
        assert_eq!(doc.page_count(), 0);
        let other = testing::numbered_pdf(2);
        assert_eq!(doc.insert_document(0, &other).unwrap(), 2);
        assert_eq!(doc.insert_document(1, &other).unwrap(), 2);
        // 1, 1, 2, 2
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            20,
            10,
            image::Rgba([0, 0, 0, 255]),
        ));
        doc.insert_image_page(2, &img, (400.0, 200.0)).unwrap();
        let doc = Document::from_bytes(doc.to_bytes().unwrap(), None).unwrap();
        assert_eq!(doc.page_count(), 5);
        let texts: Vec<String> = (0..5).map(|p| doc.page_text(p).unwrap()).collect();
        assert!(texts[0].contains("Page 1") && texts[1].contains("Page 1"));
        assert!(texts[3].contains("Page 2") && texts[4].contains("Page 2"));
        assert_eq!(doc.page_size(2).unwrap(), (400.0, 200.0));
        let r = doc.render(2, 1.0).unwrap();
        assert_eq!(r.get_pixel(200, 100).0[0], 0, "the image fills the page");
    }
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
