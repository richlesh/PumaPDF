// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tools > Recognize Text (OCR): reads scanned pages with the system's OCR
//! engine in the background and adds an invisible text layer to them.

use super::*;
use pumapdf_core::ocr::{self, OcrLanguage};
use std::sync::OnceLock;

/// The engine's languages, read once (macOS takes about half a second).
fn languages() -> &'static std::result::Result<Vec<OcrLanguage>, String> {
    static LANGS: OnceLock<std::result::Result<Vec<OcrLanguage>, String>> = OnceLock::new();
    LANGS.get_or_init(|| ocr::languages().map_err(|e| e.to_string()))
}

impl Ctl {
    /// Show the OCR dialog: the selected pages when there are some, else
    /// the whole document; the language used last, else English.
    pub(super) fn open_ocr(&self) {
        if self.doc.is_none() {
            return;
        }
        let w = self.window();
        w.set_ocr_engine(ocr::engine_name().into());
        w.set_ocr_scope(if self.selection.is_empty() { 1 } else { 0 });
        match languages() {
            Ok(langs) => {
                let names: Vec<SharedString> =
                    langs.iter().map(|l| l.name.clone().into()).collect();
                w.set_ocr_languages(slint::ModelRc::new(VecModel::from(names)));
                let last = langs
                    .iter()
                    .position(|l| l.code == self.settings.ocr_language);
                let index = last.or_else(|| ocr::default_index(langs)).unwrap_or(0);
                w.set_ocr_language(index as i32);
                w.set_ocr_error(SharedString::new());
            }
            Err(e) => {
                w.set_ocr_languages(slint::ModelRc::new(VecModel::<SharedString>::default()));
                w.set_ocr_error(e.as_str().into());
            }
        }
        w.set_show_ocr_dialog(true);
    }

    /// Recognize pressed: start the background run.
    pub(super) fn ocr_ok(&mut self) {
        let w = self.window();
        let Ok(langs) = languages() else { return };
        let Some(lang) = langs.get(w.get_ocr_language().max(0) as usize) else {
            return;
        };
        let pages: Vec<usize> = if w.get_ocr_scope() == 0 {
            self.selection.iter().copied().collect()
        } else {
            (0..self.page_count()).collect()
        };
        if pages.is_empty() {
            return;
        }
        w.set_show_ocr_dialog(false);
        self.settings.ocr_language = lang.code.clone();
        self.share_settings();
        let n = pages.len();
        self.show_message(
            "Recognizing Text",
            &format!(
                "PumaPDF is recognizing the text of {n} page{} in {} in the background. \
                 You can keep working; you will be told when it is done.",
                plural(n),
                lang.name
            ),
        );
        self.start_ocr(pages, lang.code.clone());
    }

    /// Recognize `pages` in `language` on a worker thread. The document is
    /// locked only to render a page and to add its words.
    pub(super) fn start_ocr(&self, pages: Vec<usize>, language: String) {
        let Some(doc) = self.doc.clone() else { return };
        let tx = self.tasks_tx.clone();
        self.set_status("Recognizing text…");
        std::thread::spawn(move || {
            let (mut done, mut skipped, mut words) = (Vec::new(), 0, 0);
            let n = pages.len();
            let mut error = None;
            for (k, &page) in pages.iter().enumerate() {
                let _ = tx.send(TaskMsg::Done(format!(
                    "Recognizing text on page {} ({} of {n})…",
                    page + 1,
                    k + 1
                )));
                let result = (|| -> pumapdf_core::Result<Option<usize>> {
                    let image = {
                        let d = doc.lock().unwrap();
                        if page >= d.page_count() {
                            return Ok(None);
                        }
                        if d.text_char_count(page)? >= ocr::TEXT_PAGE_CHARS {
                            return Ok(None);
                        }
                        d.render_dpi(page, ocr::OCR_DPI)?
                    };
                    let found = ocr::recognize(&image, &language)?;
                    doc.lock().unwrap().add_text_layer(page, &found)?;
                    Ok(Some(found.len()))
                })();
                match result {
                    Ok(None) => skipped += 1,
                    Ok(Some(0)) => {}
                    Ok(Some(count)) => {
                        words += count;
                        done.push(page);
                    }
                    Err(e) => {
                        error = Some(format!("Page {}: {e}", page + 1));
                        break;
                    }
                }
            }
            let _ = tx.send(TaskMsg::Ocred {
                pages: done,
                skipped,
                words,
                error,
            });
        });
    }

    /// The run ended: show the new text, as one undo step.
    pub(super) fn ocr_done(
        &mut self,
        pages: Vec<usize>,
        skipped: usize,
        words: usize,
        error: Option<String>,
    ) {
        if !pages.is_empty() {
            self.hold_history = true;
            for &p in &pages {
                self.page_edited(p);
            }
            self.hold_history = false;
            self.snapshot();
        }
        let n = pages.len();
        let mut status = format!(
            "Recognized {words} word{} on {n} page{}.",
            plural(words),
            plural(n)
        );
        if skipped > 0 {
            status += &format!(
                " Skipped {skipped} page{} that already had text.",
                plural(skipped)
            );
        }
        if n > 0 {
            status += " Save to keep the text.";
        }
        self.set_status(&status);
        match error {
            Some(e) => self.show_message("Text Recognition Stopped", &format!("{e}\n\n{status}")),
            None => self.show_message("Text Recognition Done", &status),
        }
    }
}
