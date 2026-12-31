// SPDX-License-Identifier: AGPL-3.0-or-later
//! Text recognition (OCR) with the operating system's engine, and the
//! invisible text layer that makes a scanned page searchable and selectable.
//!
//! - macOS: the Vision framework.
//! - Windows: `Windows.Media.Ocr`, with the OCR languages Windows has.
//! - Linux and others: the `tesseract` command, when it is installed.
//!
//! Recognized words are written as invisible text (render mode 3) over the
//! picture of each word, sized to cover it, as in "searchable" PDFs.

use crate::{Document, Error, Result};
use image::RgbaImage;
use pdfium_render::prelude::*;

/// A recognized word. The box is a fraction of the image, from the top left.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// A language the engine reads: the code it takes and a name to show.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrLanguage {
    pub code: String,
    pub name: String,
}

/// Resolution pages are rendered at for recognition.
pub const OCR_DPI: f32 = 300.0;

/// Pages with at least this many characters of text are left alone, so
/// typed text is never doubled and a page is not recognized twice.
pub const TEXT_PAGE_CHARS: usize = 1;

/// The engine's name, for messages.
pub fn engine_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS Vision"
    } else if cfg!(target_os = "windows") {
        "Windows OCR"
    } else {
        "Tesseract"
    }
}

/// The languages the engine can read, English first when it has it.
pub fn languages() -> Result<Vec<OcrLanguage>> {
    let mut langs = platform::languages()?;
    if langs.is_empty() {
        return Err(ocr_error("no OCR languages are installed"));
    }
    langs.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(i) = default_index(&langs) {
        let en = langs.remove(i);
        langs.insert(0, en);
    }
    Ok(langs)
}

/// The index of English (United States first) in `langs`, if present.
pub fn default_index(langs: &[OcrLanguage]) -> Option<usize> {
    let code = |l: &OcrLanguage| l.code.to_ascii_lowercase();
    langs
        .iter()
        .position(|l| matches!(code(l).as_str(), "en-us" | "eng" | "en"))
        .or_else(|| langs.iter().position(|l| code(l).starts_with("en")))
}

/// Recognize the words in `image` in `language` (a code from [`languages`]).
pub fn recognize(image: &RgbaImage, language: &str) -> Result<Vec<OcrWord>> {
    let words = platform::recognize(image, language)?;
    Ok(words
        .into_iter()
        .filter(|w| !w.text.trim().is_empty() && w.right > w.left && w.bottom > w.top)
        .collect())
}

pub(crate) fn ocr_error(msg: impl Into<String>) -> Error {
    Error::Ocr(msg.into())
}

/// A readable name for a language code (ISO 639-1 or Tesseract's 639-2).
fn language_name(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code);
    let region = code.split(['-', '_']).nth(1);
    let name = match base.to_ascii_lowercase().as_str() {
        "en" | "eng" => "English",
        "fr" | "fra" => "French",
        "de" | "deu" => "German",
        "es" | "spa" => "Spanish",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "nl" | "nld" => "Dutch",
        "sv" | "swe" => "Swedish",
        "da" | "dan" => "Danish",
        "nb" | "no" | "nor" => "Norwegian",
        "fi" | "fin" => "Finnish",
        "pl" | "pol" => "Polish",
        "cs" | "ces" => "Czech",
        "tr" | "tur" => "Turkish",
        "ru" | "rus" => "Russian",
        "uk" | "ukr" => "Ukrainian",
        "el" | "ell" => "Greek",
        "ar" | "ara" => "Arabic",
        "he" | "heb" => "Hebrew",
        "hi" | "hin" => "Hindi",
        "th" | "tha" => "Thai",
        "vi" | "vie" => "Vietnamese",
        "id" | "ind" => "Indonesian",
        "ms" | "msa" => "Malay",
        "ja" | "jpn" => "Japanese",
        "ko" | "kor" => "Korean",
        "zh" | "chi" => match (region, code) {
            (_, c) if c.contains("Hant") || c.ends_with("tra") => "Chinese (Traditional)",
            _ => "Chinese (Simplified)",
        },
        "osd" => "Orientation and script",
        _ => return code.to_string(),
    };
    match region {
        Some(r) if base.len() == 2 && !r.starts_with("Han") => format!("{name} ({r})"),
        _ => name.to_string(),
    }
}

impl Document {
    /// How many characters of text `page` has (whitespace not counted).
    pub fn text_char_count(&self, page: usize) -> Result<usize> {
        Ok(self
            .page_text(page)?
            .chars()
            .filter(|c| !c.is_whitespace())
            .count())
    }

    /// Recognize `page` in `language` and add its words as an invisible
    /// text layer. Returns the number of words added.
    pub fn ocr_page(&mut self, page: usize, language: &str) -> Result<usize> {
        self.ocr_page_with(Engine::System, page, language)
    }

    /// Like [`Document::ocr_page`] with a chosen engine.
    pub fn ocr_page_with(&mut self, engine: Engine, page: usize, language: &str) -> Result<usize> {
        let image = self.render_dpi(page, OCR_DPI)?;
        let words = recognize_with(engine, &image, language)?;
        self.add_text_layer(page, &words)?;
        Ok(words.len())
    }

    /// Write `words` (boxes as fractions of the page as displayed) on `page`
    /// as invisible text, each word stretched to cover its box.
    pub fn add_text_layer(&mut self, page: usize, words: &[OcrWord]) -> Result<()> {
        if words.is_empty() {
            return Ok(());
        }
        let (pw, ph) = self.page_size(page)?;
        let t = self.page_transform(page)?;
        let turns = t.quarter_turns();
        let font = self.pdf_mut().fonts_mut().helvetica();
        let mut p = self.page(page)?;
        for w in words {
            let (x0, y0) = (w.left * pw, w.top * ph);
            let (bw, bh) = ((w.right - w.left) * pw, (w.bottom - w.top) * ph);
            if bw < 0.5 || bh < 0.5 {
                continue;
            }
            // Helvetica's glyphs reach about 0.93 em from descender to
            // ascender; the baseline sits 0.21 em above the bottom.
            let size = bh / 0.93;
            let (bx, by) = t.to_page(x0, y0 + bh - 0.21 * size);
            let mut obj = p.objects_mut().create_text_object(
                PdfPoints::new(0.0),
                PdfPoints::new(0.0),
                w.text.trim(),
                font,
                PdfPoints::new(size),
            )?;
            if let Some(text) = obj.as_text_object_mut() {
                text.set_render_mode(PdfPageTextRenderMode::Invisible)?;
            }
            obj.set_fill_color(PdfColor::new(0, 0, 0, 255))?;
            let natural = obj.width().map(|v| v.value).unwrap_or(0.0);
            if natural > 0.1 {
                obj.scale(bw / natural, 1.0)?;
            }
            if turns != 0 {
                obj.rotate_counter_clockwise_degrees(90.0 * turns as f32)?;
            }
            obj.translate(PdfPoints::new(bx), PdfPoints::new(by))?;
        }
        p.regenerate_content()?;
        Ok(())
    }
}

/// Parse Tesseract's TSV output into words (boxes as fractions of the image).
pub(crate) fn parse_tesseract_tsv(tsv: &str, width: u32, height: u32) -> Vec<OcrWord> {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    tsv.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 12 || f[0] != "5" {
                return None;
            }
            let num = |i: usize| f[i].trim().parse::<f32>().ok();
            let (l, t, bw, bh) = (num(6)?, num(7)?, num(8)?, num(9)?);
            let text = f[11..].join("\t").trim().to_string();
            (!text.is_empty()).then_some(OcrWord {
                text,
                left: l / w,
                top: t / h,
                right: (l + bw) / w,
                bottom: (t + bh) / h,
            })
        })
        .collect()
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use objc2::rc::Retained;
    use objc2::{msg_send, AnyThread};
    use objc2_core_foundation::CGRect;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSRange, NSString};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRecognizedText,
        VNRecognizedTextObservation, VNRectangleObservation, VNRequest,
        VNRequestTextRecognitionLevel,
    };

    fn request(language: Option<&str>) -> Retained<VNRecognizeTextRequest> {
        let req = VNRecognizeTextRequest::new();
        req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        req.setUsesLanguageCorrection(true);
        if let Some(code) = language {
            let langs = NSArray::from_retained_slice(&[NSString::from_str(code)]);
            req.setRecognitionLanguages(&langs);
        }
        req
    }

    pub fn languages() -> Result<Vec<OcrLanguage>> {
        let req = request(None);
        let codes = unsafe { req.supportedRecognitionLanguagesAndReturnError() }
            .map_err(|e| ocr_error(e.localizedDescription().to_string()))?;
        Ok(codes
            .iter()
            .map(|c| {
                let code = c.to_string();
                OcrLanguage {
                    name: language_name(&code),
                    code,
                }
            })
            .collect())
    }

    pub fn recognize(image: &RgbaImage, language: &str) -> Result<Vec<OcrWord>> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image.clone())
            .to_rgb8()
            .write_to(&mut png, image::ImageFormat::Png)?;
        let data = NSData::with_bytes(png.get_ref());
        let options = NSDictionary::new();
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &data,
            &options,
        );
        let req = request(Some(language));
        let as_request: &VNRequest = &req;
        let requests = NSArray::from_slice(&[as_request]);
        handler
            .performRequests_error(&requests)
            .map_err(|e| ocr_error(e.localizedDescription().to_string()))?;
        let mut out = Vec::new();
        let Some(results) = req.results() else {
            return Ok(out);
        };
        for obs in results.iter() {
            let Some(best) = obs.topCandidates(1).firstObject() else {
                continue;
            };
            words_of(&obs, &best, &mut out);
        }
        Ok(out)
    }

    /// The words of one recognized line, each with its own box when Vision
    /// gives one, else a share of the line's box by character count.
    fn words_of(
        line: &VNRecognizedTextObservation,
        text: &VNRecognizedText,
        out: &mut Vec<OcrWord>,
    ) {
        let s = text.string().to_string();
        let line_box = unsafe { line.boundingBox() };
        let total_chars = s.chars().count().max(1) as f64;
        let mut utf16 = 0usize;
        let mut chars_before = 0usize;
        let mut word = String::new();
        let mut start16 = 0usize;
        let mut start_char = 0usize;
        let mut flush = |word: &mut String, start16: usize, end16: usize, c0: usize, c1: usize| {
            if word.is_empty() {
                return;
            }
            let r = word_box(text, start16, end16).unwrap_or_else(|| {
                let x = line_box.size.width;
                CGRect {
                    origin: objc2_core_foundation::CGPoint {
                        x: line_box.origin.x + x * c0 as f64 / total_chars,
                        y: line_box.origin.y,
                    },
                    size: objc2_core_foundation::CGSize {
                        width: x * (c1 - c0) as f64 / total_chars,
                        height: line_box.size.height,
                    },
                }
            });
            // Vision's boxes are normalized with the origin at the bottom left.
            out.push(OcrWord {
                text: std::mem::take(word),
                left: r.origin.x as f32,
                right: (r.origin.x + r.size.width) as f32,
                top: (1.0 - (r.origin.y + r.size.height)) as f32,
                bottom: (1.0 - r.origin.y) as f32,
            });
        };
        for ch in s.chars() {
            if ch.is_whitespace() {
                flush(&mut word, start16, utf16, start_char, chars_before);
            } else {
                if word.is_empty() {
                    start16 = utf16;
                    start_char = chars_before;
                }
                word.push(ch);
            }
            utf16 += ch.len_utf16();
            chars_before += 1;
        }
        flush(&mut word, start16, utf16, start_char, chars_before);
    }

    fn word_box(text: &VNRecognizedText, start: usize, end: usize) -> Option<CGRect> {
        let range = NSRange::new(start, end - start);
        let mut err: *mut NSError = std::ptr::null_mut();
        let obs: Option<Retained<VNRectangleObservation>> =
            unsafe { msg_send![text, boundingBoxForRange: range, error: &mut err] };
        obs.map(|o| unsafe { o.boundingBox() })
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    fn win(e: windows::core::Error) -> Error {
        ocr_error(e.message().to_string())
    }

    fn init() {
        // Already initialized on this thread is fine.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    pub fn languages() -> Result<Vec<OcrLanguage>> {
        init();
        let list = OcrEngine::AvailableRecognizerLanguages().map_err(win)?;
        let mut out = Vec::new();
        for i in 0..list.Size().map_err(win)? {
            let l = list.GetAt(i).map_err(win)?;
            out.push(OcrLanguage {
                code: l.LanguageTag().map_err(win)?.to_string(),
                name: l.DisplayName().map_err(win)?.to_string(),
            });
        }
        Ok(out)
    }

    pub fn recognize(image: &RgbaImage, language: &str) -> Result<Vec<OcrWord>> {
        init();
        let lang = Language::CreateLanguage(&HSTRING::from(language)).map_err(win)?;
        let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|_| {
            ocr_error(format!(
                "Windows has no OCR for {language}. Add it in Settings > Time & language."
            ))
        })?;
        // Windows OCR limits the image size; scale large pages down.
        let max = OcrEngine::MaxImageDimension().map_err(win)?.max(1);
        let (w, h) = image.dimensions();
        let image = if w.max(h) > max {
            let k = max as f32 / w.max(h) as f32;
            image::imageops::resize(
                image,
                ((w as f32 * k) as u32).max(1),
                ((h as f32 * k) as u32).max(1),
                image::imageops::FilterType::Triangle,
            )
        } else {
            image.clone()
        };
        let (w, h) = image.dimensions();
        let mut bgra = image.into_raw();
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let writer = DataWriter::new().map_err(win)?;
        writer.WriteBytes(&bgra).map_err(win)?;
        let buffer = writer.DetachBuffer().map_err(win)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            w as i32,
            h as i32,
        )
        .map_err(win)?;
        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(win)?
            .join()
            .map_err(win)?;
        let (fw, fh) = (w as f32, h as f32);
        let mut out = Vec::new();
        let lines = result.Lines().map_err(win)?;
        for i in 0..lines.Size().map_err(win)? {
            let words = lines.GetAt(i).map_err(win)?.Words().map_err(win)?;
            for j in 0..words.Size().map_err(win)? {
                let word = words.GetAt(j).map_err(win)?;
                let r = word.BoundingRect().map_err(win)?;
                out.push(OcrWord {
                    text: word.Text().map_err(win)?.to_string(),
                    left: r.X / fw,
                    top: r.Y / fh,
                    right: (r.X + r.Width) / fw,
                    bottom: (r.Y + r.Height) / fh,
                });
            }
        }
        Ok(out)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use super::*;

    pub fn languages() -> Result<Vec<OcrLanguage>> {
        tesseract::languages()
    }

    pub fn recognize(image: &RgbaImage, language: &str) -> Result<Vec<OcrWord>> {
        tesseract::recognize(image, language)
    }
}

/// Which engine reads the pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    /// The operating system's engine (Tesseract on Linux).
    #[default]
    System,
    /// The `tesseract` command, on any platform.
    Tesseract,
}

/// Like [`languages`] for a chosen engine.
pub fn languages_with(engine: Engine) -> Result<Vec<OcrLanguage>> {
    if engine == Engine::System {
        return languages();
    }
    let mut langs = tesseract::languages()?;
    if langs.is_empty() {
        return Err(ocr_error("Tesseract has no languages installed"));
    }
    langs.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(i) = default_index(&langs) {
        let en = langs.remove(i);
        langs.insert(0, en);
    }
    Ok(langs)
}

/// Like [`recognize`] for a chosen engine.
pub fn recognize_with(engine: Engine, image: &RgbaImage, language: &str) -> Result<Vec<OcrWord>> {
    if engine == Engine::System {
        return recognize(image, language);
    }
    Ok(tesseract::recognize(image, language)?
        .into_iter()
        .filter(|w| !w.text.trim().is_empty() && w.right > w.left && w.bottom > w.top)
        .collect())
}

/// The `tesseract` command line tool: detection, languages, recognition.
pub mod tesseract {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    /// How to install Tesseract on this system.
    pub fn install_hint() -> &'static str {
        if cfg!(target_os = "macos") {
            "Install it with Homebrew: `brew install tesseract` (and `brew install tesseract-lang` for more languages)."
        } else if cfg!(target_os = "windows") {
            "Install it from https://github.com/UB-Mannheim/tesseract/wiki and add it to PATH."
        } else {
            "Install it with your package manager, for example `sudo apt install tesseract-ocr` \
             (add `tesseract-ocr-fra` and so on for more languages)."
        }
    }

    fn missing() -> Error {
        ocr_error(format!(
            "the `tesseract` command was not found. {}",
            install_hint()
        ))
    }

    /// Where the `tesseract` program is: `PUMAPDF_TESSERACT`, the PATH, or a
    /// usual install folder (apps started from a desktop have a short PATH).
    pub fn find() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("PUMAPDF_TESSERACT") {
            return Some(PathBuf::from(p));
        }
        let exe = if cfg!(windows) {
            "tesseract.exe"
        } else {
            "tesseract"
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        let extra = [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "C:\\Program Files\\Tesseract-OCR",
        ]
        .map(PathBuf::from);
        std::env::split_paths(&path)
            .chain(extra)
            .map(|d| d.join(exe))
            .find(|p| p.is_file())
    }

    /// The program, or an error with the install hint.
    fn program() -> Result<PathBuf> {
        find().ok_or_else(missing)
    }

    /// The first line of `tesseract --version`, if it is installed.
    pub fn version() -> Option<String> {
        let out = Command::new(find()?).arg("--version").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        text.lines().next().map(|l| l.trim().to_string())
    }

    pub fn languages() -> Result<Vec<OcrLanguage>> {
        let out = Command::new(program()?)
            .arg("--list-langs")
            .output()
            .map_err(|_| missing())?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text
            .lines()
            .skip(1)
            .map(str::trim)
            .filter(|c| !c.is_empty() && *c != "osd")
            .map(|c| OcrLanguage {
                code: c.to_string(),
                name: language_name(c),
            })
            .collect())
    }

    pub fn recognize(image: &RgbaImage, language: &str) -> Result<Vec<OcrWord>> {
        let dir = tempfile::tempdir()?;
        let png = dir.path().join("page.png");
        image::DynamicImage::ImageRgba8(image.clone())
            .to_rgb8()
            .save_with_format(&png, image::ImageFormat::Png)?;
        let out = Command::new(program()?)
            .arg(&png)
            .arg("stdout")
            .args(["-l", language, "tsv"])
            .output()
            .map_err(|_| missing())?;
        if !out.status.success() {
            return Err(ocr_error(format!(
                "Tesseract failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let (w, h) = image.dimensions();
        Ok(parse_tesseract_tsv(
            &String::from_utf8_lossy(&out.stdout),
            w,
            h,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::numbered_pdf;

    #[test]
    fn tesseract_tsv_is_parsed() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   1\t1\t0\t0\t0\t0\t0\t0\t1000\t500\t-1\t\n\
                   5\t1\t1\t1\t1\t1\t100\t50\t200\t40\t96.1\tHello\n\
                   5\t1\t1\t1\t1\t2\t320\t50\t180\t40\t95.0\tworld\n";
        let words = parse_tesseract_tsv(tsv, 1000, 500);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Hello");
        assert!((words[0].left - 0.1).abs() < 1e-6 && (words[0].bottom - 0.18).abs() < 1e-6);
    }

    #[test]
    fn english_comes_first() {
        let langs: Vec<OcrLanguage> = ["fr-FR", "de-DE", "en-GB", "en-US"]
            .iter()
            .map(|c| OcrLanguage {
                code: c.to_string(),
                name: language_name(c),
            })
            .collect();
        assert_eq!(default_index(&langs), Some(3));
        assert_eq!(language_name("fr-FR"), "French (FR)");
        assert_eq!(language_name("deu"), "German");
    }

    /// A scanned page (an image only) gets a text layer where its words are.
    #[test]
    fn a_scan_becomes_searchable() {
        let langs = match languages() {
            Ok(l) => l,
            Err(e) => {
                eprintln!("no OCR engine here ({e}); skipped");
                return;
            }
        };
        let lang = langs[0].code.clone();
        // A "scan": the rendering of a text page, as an image-only page.
        let text = numbered_pdf(1);
        let picture = text.render_dpi(0, OCR_DPI).unwrap();
        let mut scan = Document::new_empty().unwrap();
        scan.insert_image_page(0, &image::DynamicImage::ImageRgba8(picture), (612.0, 792.0))
            .unwrap();
        assert_eq!(scan.text_char_count(0).unwrap(), 0);
        let n = scan.ocr_page(0, &lang).unwrap();
        assert!(n >= 2, "words found: {n}");
        let scan = Document::from_bytes(scan.to_bytes().unwrap(), None).unwrap();
        let found = scan.page_text(0).unwrap();
        assert!(found.contains("Page") && found.contains('1'), "{found:?}");
        // The invisible words sit over the picture of "Page 1" (72, 700).
        let chars = scan.chars(0).unwrap();
        let p = chars.iter().find(|c| c.ch == 'P').expect("a P");
        assert!(
            (p.rect.left - 72.0).abs() < 8.0 && p.rect.bottom > 690.0 && p.rect.top < 730.0,
            "{:?}",
            p.rect
        );
        // The page still looks the same.
        let before = text.render(0, 1.0).unwrap();
        let after = scan.render(0, 1.0).unwrap();
        let dark = |i: &RgbaImage| i.pixels().filter(|p| p.0[0] < 128).count() as i64;
        assert!((dark(&before) - dark(&after)).abs() < dark(&before) / 10 + 20);
    }

    /// The Tesseract engine works on every platform when the command exists,
    /// and says how to install it when it does not.
    #[test]
    fn tesseract_engine_reads_a_page_or_explains() {
        let langs = match languages_with(Engine::Tesseract) {
            Ok(l) => l,
            Err(e) => {
                assert!(e.to_string().contains("tesseract"), "{e}");
                eprintln!("no tesseract here; skipped");
                return;
            }
        };
        assert!(tesseract::version().is_some());
        let picture = numbered_pdf(1).render_dpi(0, OCR_DPI).unwrap();
        let mut scan = Document::new_empty().unwrap();
        scan.insert_image_page(0, &image::DynamicImage::ImageRgba8(picture), (612.0, 792.0))
            .unwrap();
        let n = scan
            .ocr_page_with(Engine::Tesseract, 0, &langs[0].code)
            .unwrap();
        assert!(n >= 2, "words: {n}");
        assert!(scan.page_text(0).unwrap().contains("Page"));
    }
}
