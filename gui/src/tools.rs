// SPDX-License-Identifier: AGPL-3.0-or-later
//! The page tools of the main window: text selection and copy, search,
//! redaction marks and applying them, free text, signatures, forms,
//! Markdown export, printing and the AI tools on a selected region.
//!
//! Positions on a page come from Slint in logical pixels from the page's top
//! left corner and are kept here in PDF points (origin bottom left).
//! Rotated pages (`/Rotate`) are not mapped yet: points assume rotation 0.

use super::*;
use pumapdf_ai::{AiClient, AiConfig, Provider};
use pumapdf_core::forms::{FieldKind, FieldValue, FormField};
use pumapdf_core::markdown::{self, Block, BlockKind, MarkdownOptions};
use pumapdf_core::print::{self as printing, Duplex, PrintJob};
use pumapdf_core::signatures::{self, SignatureStore};
use pumapdf_core::stamp::TextStyle;
use pumapdf_core::{textbundle, CharBox, Rect};
use pumapdf_redact::{ImageMode, RedactArea, RedactOptions};

/// A drag shorter than this (logical pixels) is a click.
const CLICK_SLOP: f32 = 3.0;
/// Default signature width in points when placed with a click.
const SIGNATURE_WIDTH: f32 = 150.0;
/// Resolution of page regions sent to the AI service.
const AI_DPI: f32 = 200.0;

/// Kinds of [`Mark`], matching app.slint.
pub(super) const MARK_SELECTION: i32 = 0;
pub(super) const MARK_HIT: i32 = 1;
pub(super) const MARK_CURRENT_HIT: i32 = 2;
pub(super) const MARK_REDACT: i32 = 3;
pub(super) const MARK_REGION: i32 = 4;

/// State of the page tools, kept in [`Ctl`].
#[derive(Default)]
pub struct ToolState {
    pub tool: Option<Tool>,
    /// Character boxes per page, read on first use.
    pub chars: std::collections::HashMap<usize, Vec<CharBox>>,
    /// The selected region and the text in it.
    pub region: Option<(usize, Rect)>,
    pub selection_rects: Vec<(usize, Rect)>,
    pub selection_text: String,
    pub query: String,
    pub hits: Vec<(usize, Vec<Rect>)>,
    pub hit: usize,
    pub redact_marks: Vec<(usize, Rect)>,
    /// Search terms whose hits were marked; the saved file is checked for them.
    pub redact_texts: Vec<String>,
    /// Where Add Text was clicked: page and point.
    pub text_point: Option<(usize, f32, f32)>,
    /// The signature being placed: PNG bytes and height / width.
    pub signature: Option<(Vec<u8>, f32)>,
    pub form: Vec<FormField>,
    pub form_edits: std::collections::BTreeMap<usize, FieldValue>,
    pub marks: Rc<VecModel<Mark>>,
}

impl Ctl {
    pub(super) fn tools_reset(&mut self) {
        let marks = self.tools.marks.clone();
        self.tools = ToolState {
            tool: self.tools.tool,
            marks,
            ..Default::default()
        };
        self.sync_tool_flags();
        self.rebuild_marks();
    }

    /// Points per logical pixel factor for `page` at the current zoom.
    fn px_per_pt(&self, page: usize) -> f32 {
        let w = self.page_pts.get(page).map_or(1.0, |p| p.0.max(1.0));
        self.layout.sizes.get(page).map_or(1.0, |s| s.0) / w
    }

    fn transform(&self, page: usize) -> pumapdf_core::PageTransform {
        self.transforms
            .get(page)
            .copied()
            .unwrap_or_else(|| pumapdf_core::PageTransform::upright(self.page_pts[page].1))
    }

    /// A point given in page pixels, in points from the top left of the
    /// page as displayed.
    pub(super) fn px_to_view(&self, page: usize, x: f32, y: f32) -> (f32, f32) {
        let k = self.px_per_pt(page);
        (x / k, y / k)
    }

    /// A point given in page pixels, in PDF page space.
    pub(super) fn px_to_pt(&self, page: usize, x: f32, y: f32) -> (f32, f32) {
        let (vx, vy) = self.px_to_view(page, x, y);
        self.transform(page).to_page(vx, vy)
    }

    fn mark(&self, page: usize, r: Rect, kind: i32) -> Mark {
        let k = self.px_per_pt(page);
        let (vx, vy, w, h) = self.transform(page).rect_to_view(r);
        Mark {
            x: vx * k,
            y: self.layout.ys[page] + vy * k,
            width: w * k,
            height: h * k,
            page_width: self.layout.sizes[page].0,
            kind,
        }
    }

    /// Redraw selection, search hits and redaction marks.
    pub(super) fn rebuild_marks(&self) {
        let count = self.page_count();
        let ok = |p: &usize| *p < count && *p < self.layout.ys.len();
        let t = &self.tools;
        let mut marks = Vec::new();
        if let Some((p, r)) = t.region.filter(|(p, _)| ok(p)) {
            marks.push(self.mark(p, r, MARK_REGION));
        }
        for (p, r) in t.selection_rects.iter().filter(|(p, _)| ok(p)) {
            marks.push(self.mark(*p, *r, MARK_SELECTION));
        }
        for (i, (p, rects)) in t.hits.iter().enumerate().filter(|(_, (p, _))| ok(p)) {
            let kind = if i == t.hit {
                MARK_CURRENT_HIT
            } else {
                MARK_HIT
            };
            marks.extend(rects.iter().map(|r| self.mark(*p, *r, kind)));
        }
        for (p, r) in t.redact_marks.iter().filter(|(p, _)| ok(p)) {
            marks.push(self.mark(*p, *r, MARK_REDACT));
        }
        t.marks.set_vec(marks);
    }

    pub(super) fn sync_tool_flags(&self) {
        let w = self.window();
        w.set_tool(self.tools.tool.unwrap_or(Tool::Select));
        w.set_has_selection(self.tools.region.is_some());
        w.set_redact_count(self.tools.redact_marks.len() as i32);
        let pages: BTreeSet<usize> = self.tools.redact_marks.iter().map(|m| m.0).collect();
        w.set_redact_pages(pages.len() as i32);
        w.set_ai_ready(ai_ready(&self.settings.ai));
    }

    fn chars_of(&mut self, page: usize) -> &[CharBox] {
        if !self.tools.chars.contains_key(&page) {
            let chars = self
                .doc
                .as_ref()
                .and_then(|d| d.lock().unwrap().chars(page).ok())
                .unwrap_or_default();
            self.tools.chars.insert(page, chars);
        }
        &self.tools.chars[&page]
    }

    /// The page changed: render it again and forget its text.
    pub(super) fn page_edited(&mut self, page: usize) {
        self.dirty = true;
        self.tools.chars.remove(&page);
        if let Some(s) = self.page_scale.get_mut(page) {
            *s = None;
        }
        if let Some(&pt) = self.page_pts.get(page) {
            let (width, _) = layout::thumb_size(pt);
            let sf = self.window().window().scale_factor();
            self.renderer.push_thumbs(vec![Job {
                page,
                scale: width * sf / pt.0.max(1.0),
                kind: Kind::Thumb,
            }]);
        }
        self.update_title();
        self.refresh_view();
    }

    pub(super) fn set_tool(&mut self, tool: Tool) {
        self.tools.tool = Some(tool);
        if tool != Tool::Signature {
            self.tools.signature = None;
        }
        self.sync_tool_flags();
        self.set_status(match tool {
            Tool::Select => "Drag over text to select it",
            Tool::AddText => "Click where the text should start",
            Tool::Signature => "Drag a box for the signature, or click to place it",
            Tool::Redact => "Drag boxes over what to redact; click a box to remove it",
        });
    }

    /// A drag (or click) on `page` from (`x0`, `y0`) to (`x1`, `y1`) pixels.
    pub(super) fn page_drag(&mut self, page: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
        if page >= self.page_count() {
            return;
        }
        let click = (x1 - x0).abs() < CLICK_SLOP && (y1 - y0).abs() < CLICK_SLOP;
        let (ax, ay) = self.px_to_pt(page, x0, y0);
        let va = self.px_to_view(page, x0, y0);
        let vb = self.px_to_view(page, x1, y1);
        let rect = self.transform(page).rect_from_view(va, vb);
        match self.tools.tool.unwrap_or(Tool::Select) {
            Tool::Select => {
                if click {
                    self.clear_selection();
                } else {
                    self.select(page, rect);
                }
            }
            Tool::AddText => {
                self.tools.text_point = Some((page, va.0, va.1));
                let w = self.window();
                w.set_add_text_error(SharedString::new());
                w.set_show_add_text(true);
            }
            Tool::Signature => {
                // The box in view space (top left origin), as the user sees it.
                let target = if click {
                    let h = self.tools.signature.as_ref().map_or(0.4, |s| s.1) * SIGNATURE_WIDTH;
                    Rect::new(
                        va.0 - SIGNATURE_WIDTH / 2.0,
                        va.1 - h / 2.0,
                        va.0 + SIGNATURE_WIDTH / 2.0,
                        va.1 + h / 2.0,
                    )
                } else {
                    Rect::new(va.0, va.1, vb.0, vb.1).normalized()
                };
                self.place_signature(page, target);
            }
            Tool::Redact => {
                if click {
                    if let Some(i) = self
                        .tools
                        .redact_marks
                        .iter()
                        .position(|(p, r)| *p == page && r.contains(ax, ay))
                    {
                        self.tools.redact_marks.remove(i);
                    }
                } else if rect.width() > 1.0 && rect.height() > 1.0 {
                    self.tools.redact_marks.push((page, rect));
                }
                self.sync_tool_flags();
                self.rebuild_marks();
            }
        }
    }

    pub(super) fn select(&mut self, page: usize, rect: Rect) {
        let chars: Vec<CharBox> = self
            .chars_of(page)
            .iter()
            .filter(|c| {
                let (x, y) = c.rect.center();
                rect.contains(x, y)
            })
            .cloned()
            .collect();
        self.tools.selection_text = pumapdf_core::text::text_in_rect(self.chars_of(page), rect);
        self.tools.selection_rects = merge_runs(&chars).into_iter().map(|r| (page, r)).collect();
        self.tools.region = Some((page, rect));
        self.sync_tool_flags();
        self.rebuild_marks();
        let n = self
            .tools
            .selection_text
            .chars()
            .filter(|c| !c.is_whitespace())
            .count();
        self.set_status(&if n == 0 {
            "Region selected (no text in it)".to_string()
        } else {
            format!(
                "{n} characters selected. Copy with {}C.",
                if cfg!(target_os = "macos") {
                    "⌘"
                } else {
                    "Ctrl+"
                }
            )
        });
    }

    pub(super) fn clear_selection(&mut self) {
        self.tools.region = None;
        self.tools.selection_rects.clear();
        self.tools.selection_text.clear();
        self.sync_tool_flags();
        self.rebuild_marks();
    }

    // ---- Search ----

    pub(super) fn find(&mut self, query: &str) {
        self.tools.query = query.trim().to_string();
        self.tools.hits.clear();
        self.tools.hit = 0;
        let w = self.window();
        if self.tools.query.is_empty() {
            w.set_find_status(SharedString::new());
            self.rebuild_marks();
            return;
        }
        if let Some(doc) = self.doc.clone() {
            let doc = doc.lock().unwrap();
            for p in 0..doc.page_count() {
                for hit in doc.search(p, &self.tools.query, false).unwrap_or_default() {
                    self.tools.hits.push((p, hit));
                }
            }
        }
        self.show_hit();
    }

    pub(super) fn find_step(&mut self, back: bool) {
        let n = self.tools.hits.len();
        if n == 0 {
            let q = self.window().get_find_text().to_string();
            if !q.trim().is_empty() && q.trim() != self.tools.query {
                self.find(&q);
            }
            return;
        }
        self.tools.hit = if back {
            (self.tools.hit + n - 1) % n
        } else {
            (self.tools.hit + 1) % n
        };
        self.show_hit();
    }

    fn show_hit(&mut self) {
        let w = self.window();
        let n = self.tools.hits.len();
        w.set_find_status(if n == 0 {
            "Not found".into()
        } else {
            format!("{} of {n}", self.tools.hit + 1).into()
        });
        if let Some((p, rects)) = self.tools.hits.get(self.tools.hit).cloned() {
            if let Some(r) = rects.first() {
                let m = self.mark(p, *r, MARK_CURRENT_HIT);
                let top = self.clamp_scroll(m.y - w.get_view_height() / 3.0);
                w.set_scroll_y(-top);
                self.refresh_view();
            }
        }
        self.rebuild_marks();
    }

    // ---- Redaction ----

    pub(super) fn mark_selection(&mut self) {
        let rects = if self.tools.selection_rects.is_empty() {
            self.tools.region.into_iter().collect()
        } else {
            std::mem::take(&mut self.tools.selection_rects)
        };
        self.tools.redact_marks.extend(rects);
        self.clear_selection();
    }

    pub(super) fn mark_search_hits(&mut self) {
        let q = self.window().get_find_text().trim().to_string();
        if q != self.tools.query {
            self.find(&q);
        }
        if self.tools.hits.is_empty() {
            self.set_status("Nothing to mark: the text was not found");
            return;
        }
        let n = self.tools.hits.len();
        for (p, rects) in std::mem::take(&mut self.tools.hits) {
            self.tools
                .redact_marks
                .extend(rects.into_iter().map(|r| (p, r)));
        }
        if !self.tools.redact_texts.contains(&q) {
            self.tools.redact_texts.push(q);
        }
        self.window().set_find_status(SharedString::new());
        self.sync_tool_flags();
        self.rebuild_marks();
        self.set_status(&format!(
            "Marked {n} match{} for redaction",
            if n == 1 { "" } else { "es" }
        ));
    }

    pub(super) fn clear_redaction_marks(&mut self) {
        self.tools.redact_marks.clear();
        self.tools.redact_texts.clear();
        self.sync_tool_flags();
        self.rebuild_marks();
    }

    /// The marks grouped by page, as the redaction engine takes them.
    pub(super) fn redact_areas(&self) -> Vec<RedactArea> {
        let mut by_page: std::collections::BTreeMap<usize, Vec<Rect>> = Default::default();
        for (p, r) in &self.tools.redact_marks {
            by_page.entry(*p).or_default().push(*r);
        }
        by_page
            .into_iter()
            .map(|(page, rects)| RedactArea { page, rects })
            .collect()
    }

    /// Redact and verify in the background, then write `path` and open it.
    pub(super) fn apply_redactions(&self, path: PathBuf) {
        let areas = self.redact_areas();
        let w = self.window();
        let options = RedactOptions {
            images: if w.get_redact_remove_images() {
                ImageMode::Remove
            } else {
                ImageMode::Blank
            },
            paths: true,
            sanitize: !w.get_redact_keep_metadata(),
            texts: self.tools.redact_texts.clone(),
        };
        let texts = self.tools.redact_texts.clone();
        let tx = self.tasks_tx.clone();
        let Some(doc) = self.doc.clone() else { return };
        self.set_status("Redacting and checking the result…");
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<Vec<u8>> {
                let bytes = doc.lock().unwrap().to_bytes()?;
                let redacted = pumapdf_redact::redact_with_report(&bytes, &areas, &options)?;
                pumapdf_redact::verify(&redacted.bytes, &areas, &texts)?.ensure()?;
                let tmp = path.with_extension("pdf.pumapdf-tmp");
                std::fs::write(&tmp, &redacted.bytes)?;
                std::fs::rename(&tmp, &path)?;
                Ok(redacted.bytes)
            })();
            let _ = tx.send(match result {
                Ok(bytes) => TaskMsg::Redacted(path, bytes),
                Err(e) => TaskMsg::Failed(format!("Redaction was not saved: {e:#}")),
            });
        });
    }

    /// Open the verified redacted file in place of the document.
    pub(super) fn redacted(&mut self, path: PathBuf, bytes: Vec<u8>) {
        match Document::from_bytes(bytes, None) {
            Ok(doc) => {
                let n = self.tools.redact_marks.len();
                self.remember_dir(&path);
                self.load(Some(doc), Some(path.clone()));
                self.set_status(&format!(
                    "Redacted {n} area{} and saved {}. The check found none of the redacted text.",
                    if n == 1 { "" } else { "s" },
                    path.display()
                ));
            }
            Err(e) => self.show_message("Could not open the redacted file", &e.to_string()),
        }
    }

    // ---- Free text and signatures ----

    pub(super) fn add_text_ok(&mut self) {
        let w = self.window();
        let Some((page, vx, vy)) = self.tools.text_point else {
            return;
        };
        let text = w.get_add_text_text().to_string();
        if text.trim().is_empty() {
            return w.set_add_text_error("Type the text to add.".into());
        }
        let size: f32 = match w.get_add_text_size().trim().parse() {
            Ok(s) if (1.0..=200.0).contains(&s) => s,
            _ => return w.set_add_text_error("The size must be a number from 1 to 200.".into()),
        };
        let Some(color) = parse_hex_color(&w.get_add_text_color()) else {
            return w.set_add_text_error(
                "The color must be six hex digits, such as 000000 or 1a4fd0.".into(),
            );
        };
        let font = [
            "helvetica",
            "helvetica-bold",
            "times",
            "times-bold",
            "courier",
        ][w.get_add_text_font().clamp(0, 4) as usize];
        let style = TextStyle {
            font: font.into(),
            size,
            color,
            ..TextStyle::default()
        };
        // The click is the top left of the text; the engine wants the
        // baseline, which is lower on the page as displayed.
        let (x, y) = self.transform(page).to_page(vx, vy + size * 0.8);
        let result = self
            .doc
            .as_ref()
            .map(|d| d.lock().unwrap().add_text(page, x, y, &text, &style));
        match result {
            Some(Ok(())) => {
                w.set_show_add_text(false);
                w.set_add_text_text(SharedString::new());
                self.page_edited(page);
                self.set_status("Text added. Save to keep it.");
            }
            Some(Err(e)) => w.set_add_text_error(e.to_string().into()),
            None => {}
        }
    }

    pub(super) fn signature_store(&self) -> SignatureStore {
        SignatureStore::new(kit::paths::config_dir().join("pumapdf-signatures"))
    }

    pub(super) fn refresh_signatures(&self) {
        let store = self.signature_store();
        let names = store.list().unwrap_or_default();
        let previews: Vec<Image> = names
            .iter()
            .map(|n| {
                store
                    .load(n)
                    .ok()
                    .and_then(|png| png_image(&png))
                    .unwrap_or_default()
            })
            .collect();
        let w = self.window();
        let names: Vec<SharedString> = names.into_iter().map(Into::into).collect();
        w.set_signature_names(Rc::new(VecModel::from(names)).into());
        w.set_signature_previews(Rc::new(VecModel::from(previews)).into());
    }

    pub(super) fn import_signature(&mut self, path: &Path) {
        let w = self.window();
        let name = {
            let typed = w.get_signature_new_name().trim().to_string();
            if typed.is_empty() {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Signature".into())
            } else {
                typed
            }
        };
        let result = signatures::signature_from_image(path)
            .and_then(|png| self.signature_store().save(&name, &png));
        match result {
            Ok(_) => {
                w.set_signature_error(SharedString::new());
                w.set_signature_new_name(SharedString::new());
                self.refresh_signatures();
            }
            Err(e) => w.set_signature_error(e.to_string().into()),
        }
    }

    pub(super) fn delete_signature(&mut self, index: usize) {
        let store = self.signature_store();
        if let Some(name) = store.list().unwrap_or_default().get(index) {
            if let Err(e) = store.delete(name) {
                self.window().set_signature_error(e.to_string().into());
            }
        }
        self.refresh_signatures();
    }

    pub(super) fn choose_signature(&mut self, index: usize) {
        let store = self.signature_store();
        let Some(name) = store.list().unwrap_or_default().get(index).cloned() else {
            return;
        };
        match store.load(&name) {
            Ok(png) => {
                let aspect = image::load_from_memory(&png)
                    .map(|i| i.height() as f32 / i.width().max(1) as f32)
                    .unwrap_or(0.4);
                self.window().set_show_signatures_dialog(false);
                self.set_tool(Tool::Signature);
                self.tools.signature = Some((png, aspect));
            }
            Err(e) => self.window().set_signature_error(e.to_string().into()),
        }
    }

    /// Put the chosen signature in `target`, a box in view space (points from
    /// the top left of the displayed page, `top` < `bottom` is not required),
    /// keeping its proportions.
    pub(super) fn place_signature(&mut self, page: usize, target: Rect) {
        let Some((png, aspect)) = self.tools.signature.clone() else {
            self.window().set_show_signatures_dialog(true);
            return;
        };
        let (mut w, mut h) = (target.width(), target.width() * aspect);
        if h > target.height() && target.height() > 1.0 {
            h = target.height();
            w = h / aspect;
        }
        let (cx, cy) = target.center();
        let rect = self
            .transform(page)
            .rect_from_view((cx - w / 2.0, cy - h / 2.0), (cx + w / 2.0, cy + h / 2.0));
        let result = self
            .doc
            .as_ref()
            .map(|d| d.lock().unwrap().add_image(page, rect, &png));
        match result {
            Some(Ok(())) => {
                self.page_edited(page);
                self.set_status("Signature placed. Save to keep it.");
            }
            Some(Err(e)) => self.show_message("Could not place the signature", &e.to_string()),
            None => {}
        }
    }

    // ---- Forms ----

    pub(super) fn open_form(&mut self) {
        let fields = self
            .doc
            .as_ref()
            .map(|d| d.lock().unwrap().form_fields())
            .transpose();
        let fields = match fields {
            Ok(f) => f.unwrap_or_default(),
            Err(e) => return self.show_message("Could not read the form", &e.to_string()),
        };
        let rows: Vec<FieldRow> = fields.iter().map(field_row).collect();
        self.tools.form = fields;
        self.tools.form_edits.clear();
        let w = self.window();
        w.set_form_fields(Rc::new(VecModel::from(rows)).into());
        w.set_form_error(SharedString::new());
        w.set_form_flatten(false);
        w.set_show_form_dialog(true);
    }

    pub(super) fn form_edit(&mut self, index: usize, value: FieldValue) {
        if index < self.tools.form.len() {
            self.tools.form_edits.insert(index, value);
        }
    }

    pub(super) fn form_choice(&mut self, index: usize, choice: usize) {
        if let Some(opt) = self
            .tools
            .form
            .get(index)
            .and_then(|f| f.options.get(choice))
            .cloned()
        {
            self.form_edit(index, FieldValue::Choice(opt));
        }
    }

    pub(super) fn apply_form(&mut self) {
        let w = self.window();
        let Some(doc) = self.doc.clone() else { return };
        let edits: Vec<(String, FieldValue)> = self
            .tools
            .form_edits
            .iter()
            .map(|(i, v)| (self.tools.form[*i].name.clone(), v.clone()))
            .collect();
        let flatten = w.get_form_flatten();
        if edits.is_empty() && !flatten {
            w.set_show_form_dialog(false);
            return;
        }
        let pairs: Vec<(&str, FieldValue)> =
            edits.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
        let result = {
            let mut d = doc.lock().unwrap();
            d.set_fields(&pairs)
                .and_then(|_| if flatten { d.flatten_forms() } else { Ok(()) })
        };
        match result {
            Ok(()) => {
                w.set_show_form_dialog(false);
                self.dirty = true;
                let pages: BTreeSet<usize> = self.tools.form.iter().map(|f| f.page).collect();
                for p in pages {
                    self.page_edited(p);
                }
                self.set_status(&format!(
                    "Filled {} field{}{}. Save to keep the values.",
                    edits.len(),
                    if edits.len() == 1 { "" } else { "s" },
                    if flatten {
                        " and flattened the form"
                    } else {
                        ""
                    }
                ));
            }
            Err(e) => w.set_form_error(e.to_string().into()),
        }
    }

    // ---- Markdown export ----

    pub(super) fn export_markdown(&self, pages: Vec<usize>, dir: PathBuf) {
        let w = self.window();
        let options = MarkdownOptions {
            images: w.get_md_images(),
            tables: w.get_md_tables(),
        };
        let (clean, ocr) = (w.get_md_ai_clean(), w.get_md_ai_ocr());
        let ai = self.settings.ai.clone();
        self.run_task("Exporting Markdown…", move |doc| {
            let mut md = doc.markdown(&pages, &options)?;
            if ocr || clean {
                let client = AiClient::new(ai)?;
                if ocr {
                    let mut read = 0;
                    for &p in &pages {
                        if doc.plain_text(p)?.trim().is_empty() {
                            let png = render_png(doc, p, None)?;
                            let text = client.ocr_page(&png)?;
                            md.blocks.push(Block {
                                page: p,
                                top: f32::MAX,
                                kind: BlockKind::Paragraph { text },
                            });
                            read += 1;
                        }
                    }
                    if read > 0 {
                        // Keep page order: OCR pages have no other blocks.
                        let order: Vec<usize> = pages.clone();
                        md.blocks
                            .sort_by_key(|b| order.iter().position(|&p| p == b.page));
                        md.text = markdown::render(&md.blocks);
                    }
                }
                if clean {
                    md.text = client.clean_markdown(&md.text)?;
                }
            }
            textbundle::write_textbundle(&dir, &md, true)?;
            Ok(format!("Wrote {}", dir.display()))
        });
    }

    // ---- Printing ----

    pub(super) fn open_print(&mut self) {
        let w = self.window();
        let printers = printing::list_printers().unwrap_or_default();
        let default = printers.iter().position(|p| p.is_default).unwrap_or(0);
        let names: Vec<SharedString> = printers.into_iter().map(|p| p.name.into()).collect();
        w.set_printers(Rc::new(VecModel::from(names)).into());
        w.set_print_printer(default as i32);
        w.set_print_error(SharedString::new());
        w.set_show_print_dialog(true);
    }

    pub(super) fn print_ok(&mut self) {
        let w = self.window();
        let count = self.page_count();
        let spec = w.get_print_pages();
        let pages = if spec.trim().is_empty() || spec.trim().eq_ignore_ascii_case("all") {
            Vec::new()
        } else {
            match pages::parse_page_ranges(&spec, count) {
                Ok(p) => p,
                Err(e) => return w.set_print_error(e.to_string().into()),
            }
        };
        let copies: u32 = match w.get_print_copies().trim().parse() {
            Ok(n) if (1..=999).contains(&n) => n,
            _ => return w.set_print_error("Copies must be a number from 1 to 999.".into()),
        };
        let printer = w
            .get_printers()
            .row_data(w.get_print_printer().max(0) as usize)
            .map(|s| s.to_string());
        let job = PrintJob {
            printer,
            pages,
            copies,
            duplex: match w.get_print_duplex() {
                1 => Duplex::LongEdge,
                2 => Duplex::ShortEdge,
                _ => Duplex::Off,
            },
            color: !w.get_print_gray(),
            fit_to_page: w.get_print_fit(),
            title: self.file_name(),
        };
        w.set_show_print_dialog(false);
        self.run_task("Sending to the printer…", move |doc| {
            printing::print(doc, &job)?;
            Ok(format!(
                "Sent to {}",
                job.printer.as_deref().unwrap_or("the default printer")
            ))
        });
    }

    // ---- AI on a region ----

    pub(super) fn ai_region(&self, what: i32) {
        let Some((page, rect)) = self.tools.region else {
            return;
        };
        let ai = self.settings.ai.clone();
        let text = self.tools.selection_text.clone();
        let tx = self.tasks_tx.clone();
        let Some(doc) = self.doc.clone() else { return };
        let title =
            ["Markdown Table", "LaTeX Formula", "Text"][what.clamp(0, 2) as usize].to_string();
        self.set_status("Asking the AI service…");
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<String> {
                let png = render_png(&doc.lock().unwrap(), page, Some(rect))?;
                let client = AiClient::new(ai)?;
                Ok(match what {
                    0 => client.table_to_markdown(
                        &png,
                        (!text.trim().is_empty()).then_some(text.as_str()),
                    )?,
                    1 => client.formula_to_latex(&png)?,
                    _ => client.ocr_page(&png)?,
                })
            })();
            let _ = tx.send(match result {
                Ok(t) => TaskMsg::Result(title, t),
                Err(e) => TaskMsg::Failed(format!("{e:#}")),
            });
        });
    }

    // ---- AI settings ----

    pub(super) fn show_ai_settings(&self) {
        let w = self.window();
        let ai = &self.settings.ai;
        w.set_ai_provider(if ai.provider == Provider::Anthropic {
            1
        } else {
            0
        });
        w.set_ai_base_url(ai.base_url.clone().into());
        w.set_ai_model(ai.model.clone().into());
        w.set_ai_key(ai.api_key.clone().into());
    }

    pub(super) fn read_ai_settings(&mut self) {
        let w = self.window();
        let ai = &mut self.settings.ai;
        ai.provider = if w.get_ai_provider() == 1 {
            Provider::Anthropic
        } else {
            Provider::OpenAiCompatible
        };
        ai.base_url = w.get_ai_base_url().trim().to_string();
        ai.model = w.get_ai_model().trim().to_string();
        ai.api_key = w.get_ai_key().trim().to_string();
        self.sync_tool_flags();
    }
}

/// Whether an AI service is set up: a key (here or in the environment), or
/// a custom URL such as a local Ollama server.
pub fn ai_ready(ai: &AiConfig) -> bool {
    !ai.resolve_key().is_empty() || !ai.base_url.trim().is_empty()
}

/// Render a page (or a region of it) as PNG for the AI service.
fn render_png(doc: &Document, page: usize, region: Option<Rect>) -> anyhow::Result<Vec<u8>> {
    let img = doc.render_dpi(page, AI_DPI)?;
    let img = match region {
        None => img,
        Some(r) => {
            let (vx, vy, vw, vh) = doc.page_transform(page)?.rect_to_view(r);
            let k = AI_DPI / 72.0;
            let x = ((vx * k).max(0.0) as u32).min(img.width().saturating_sub(1));
            let y = ((vy * k).max(0.0) as u32).min(img.height().saturating_sub(1));
            let cw = ((vw * k) as u32).clamp(1, img.width() - x);
            let ch = ((vh * k) as u32).clamp(1, img.height() - y);
            image::imageops::crop_imm(&img, x, y, cw, ch).to_image()
        }
    };
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

/// Join neighbouring character boxes on one line into one rectangle.
pub fn merge_runs(chars: &[CharBox]) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    for c in chars.iter().filter(|c| !c.ch.is_whitespace()) {
        let r = c.rect;
        if let Some(last) = out.last_mut() {
            let same_line = (last.bottom - r.bottom).abs() < last.height().max(r.height()) * 0.5;
            let near = r.left - last.right < r.height().max(1.0) * 1.5 && r.left >= last.left - 1.0;
            if same_line && near {
                *last = last.union(&r);
                continue;
            }
        }
        out.push(r);
    }
    out
}

pub fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn png_image(png: &[u8]) -> Option<Image> {
    let rgba = image::load_from_memory(png).ok()?.into_rgba8();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    );
    Some(Image::from_rgba8(buf))
}

fn field_row(f: &FormField) -> FieldRow {
    let (kind, options) = match f.kind {
        FieldKind::Text => (0, Vec::new()),
        FieldKind::Checkbox => (1, Vec::new()),
        FieldKind::Radio | FieldKind::ComboBox | FieldKind::ListBox => (2, f.options.clone()),
        _ => (3, Vec::new()),
    };
    let value = f.value.clone().unwrap_or_default();
    let choice = options
        .iter()
        .position(|o| *o == value)
        .map_or(-1, |i| i as i32);
    let options: Vec<SharedString> = options.into_iter().map(Into::into).collect();
    FieldRow {
        name: f.name.clone().into(),
        kind_label: f.kind.label().into(),
        kind,
        page: f.page as i32 + 1,
        value: value.clone().into(),
        checked: f.value.is_some() && f.kind == FieldKind::Checkbox,
        options: Rc::new(VecModel::from(options)).into(),
        choice,
        read_only: f.read_only,
    }
}

/// Put text on the system clipboard.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(text.to_string()))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colors() {
        assert_eq!(parse_hex_color("#1a4fD0"), Some([0x1a, 0x4f, 0xd0]));
        assert_eq!(parse_hex_color("123"), None);
        assert_eq!(parse_hex_color("zzzzzz"), None);
    }

    #[test]
    fn runs_merge_per_line() {
        let c = |ch, l: f32, b: f32| CharBox {
            ch,
            rect: Rect::new(l, b, l + 6.0, b + 10.0),
            font_size: 10.0,
            font_name: String::new(),
            weight: None,
            bold: false,
            italic: false,
        };
        let chars = vec![
            c('a', 0.0, 100.0),
            c('b', 6.0, 100.0),
            c(' ', 12.0, 100.0),
            c('c', 15.0, 100.0),
            c('d', 0.0, 80.0),
        ];
        let runs = merge_runs(&chars);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0], Rect::new(0.0, 100.0, 21.0, 110.0));
    }
}
