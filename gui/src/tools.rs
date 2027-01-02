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
use pumapdf_core::forms::{FieldKind, FieldValue, FormField, FormWidget};
use pumapdf_core::links::{LinkTarget, PageLink};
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
pub(super) const MARK_OBJECT: i32 = 5;

/// What Interact mode found on each page so far.
#[derive(Default)]
pub struct InteractCache {
    links: std::collections::HashMap<usize, Vec<PageLink>>,
    widgets: std::collections::HashMap<usize, Vec<FormWidget>>,
}

/// What is under the pointer in Interact mode.
#[derive(Debug, Clone, PartialEq)]
enum Hit {
    Link(LinkTarget),
    Control(FormWidget),
}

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
    /// The selected added text or signature: page, its page objects, its box.
    pub object: Option<(usize, Vec<usize>, Rect)>,
    /// The added text being edited in the dialog: page, its objects, its box.
    pub text_edit: Option<(usize, Vec<usize>, Rect)>,
    /// Search terms whose hits were marked; the saved file is checked for them.
    pub redact_texts: Vec<String>,
    /// Where Add Text was clicked: page and point.
    pub text_point: Option<(usize, f32, f32)>,
    /// The signature being placed: PNG bytes and height / width.
    pub signature: Option<(Vec<u8>, f32)>,
    pub form: Vec<FormField>,
    /// Links and form controls per page, read on first use in Interact mode.
    pub interact: InteractCache,
    /// The form control whose dialog is open.
    pub field_edit: Option<FormWidget>,
    pub form_edits: std::collections::BTreeMap<usize, FieldValue>,
    pub marks: Rc<VecModel<Mark>>,
}

impl Ctl {
    /// Whether thumbnail `page` is left out: a search found something, but
    /// not on this page.
    pub(super) fn thumb_hidden(&self, page: usize) -> bool {
        !self.tools.hits.is_empty() && !self.tools.hits.iter().any(|(p, _)| *p == page)
    }

    /// Show only the pages with a search match in the thumbnail column (all
    /// of them when there is no search or no match).
    fn apply_thumb_filter(&self) {
        for i in 0..self.thumbs.row_count() {
            if let Some(mut row) = self.thumbs.row_data(i) {
                let hidden = self.thumb_hidden(i);
                if row.hidden != hidden {
                    row.hidden = hidden;
                    self.thumbs.set_row_data(i, row);
                }
            }
        }
    }

    /// Scroll the thumbnail column so the thumbnail of `page` is in view.
    pub(super) fn scroll_thumb_into_view(&self, page: usize) {
        const PAD: f32 = 10.0;
        const LABEL: f32 = 26.0;
        let w = self.window();
        let mut top = PAD;
        for i in 0..self.thumbs.row_count() {
            let Some(t) = self.thumbs.row_data(i).filter(|t| !t.hidden) else {
                continue;
            };
            let h = t.height + LABEL;
            if i == page {
                let view = w.get_thumbs_panel_height();
                let scroll = w.get_thumbs_scroll_y(); // <= 0
                let y = top + scroll;
                if y < 0.0 {
                    w.set_thumbs_scroll_y(-top + PAD);
                } else if y + h > view {
                    w.set_thumbs_scroll_y(-(top + h + PAD - view));
                }
                return;
            }
            top += h + PAD;
        }
    }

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
        // The I-beam selection is drawn as its text runs only.
        let boxed = !matches!(t.tool, Some(Tool::Ibeam | Tool::RedactText));
        // Redacting text lines: the text being dragged over shows as bars.
        let sel_kind = if t.tool == Some(Tool::RedactText) {
            MARK_REDACT
        } else {
            MARK_SELECTION
        };
        if let Some((p, r)) = t.region.filter(|(p, _)| ok(p) && boxed) {
            marks.push(self.mark(p, r, MARK_REGION));
        }
        for (p, r) in t.selection_rects.iter().filter(|(p, _)| ok(p)) {
            marks.push(self.mark(*p, *r, sel_kind));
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
        let w = self.window();
        match t.object.as_ref().filter(|(p, _, _)| ok(p)) {
            Some((p, _, r)) => {
                let m = self.mark(*p, *r, MARK_OBJECT);
                w.set_object_page(*p as i32);
                w.set_object_x(m.x);
                w.set_object_y(m.y);
                w.set_object_width(m.width);
                w.set_object_height(m.height);
                marks.push(m);
            }
            None => w.set_object_page(-1),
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
        self.snapshot();
        self.tools.chars.remove(&page);
        self.tools.interact = InteractCache::default();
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
        let previous = self.tools.tool.unwrap_or(Tool::Select);
        if previous != tool {
            // The modes are exclusive: drop what the previous one left behind.
            self.tools.region = None;
            self.tools.selection_rects.clear();
            self.tools.selection_text.clear();
            self.tools.text_point = None;
            self.tools.signature = None;
            self.tools.object = None;
            self.tools.text_edit = None;
            self.window().set_hover_hand(false);
            self.rebuild_marks();
        }
        self.tools.tool = Some(tool);
        self.sync_tool_flags();
        self.set_status(match tool {
            Tool::Interact => "Click a link to follow it; click a form field to fill it in",
            Tool::Object => "Click added text or a signature, then drag to move it",
            Tool::Select => "Drag a rectangle over text to select it",
            Tool::Ibeam => "Drag along the text to select it line by line",
            Tool::AddText => "Click where the text should start",
            Tool::Signature => "Drag a box for the signature, or click to place it",
            Tool::Redact => "Drag boxes over what to redact; click a box to remove it",
            Tool::RedactText => {
                "Drag along the text to redact it line by line; click a bar to remove it"
            }
        });
    }

    /// I-beam mode, during a drag: highlight the text from the press to the
    /// pointer as it moves.
    pub(super) fn page_drag_live(&mut self, page: usize, x0: f32, y0: f32, x1: f32, y1: f32) {
        let flow = matches!(self.tools.tool, Some(Tool::Ibeam | Tool::RedactText));
        if page >= self.page_count() || !flow {
            return;
        }
        if (x1 - x0).abs() < CLICK_SLOP && (y1 - y0).abs() < CLICK_SLOP {
            return;
        }
        let a = self.px_to_pt(page, x0, y0);
        let b = self.px_to_pt(page, x1, y1);
        self.select_flow(page, a, b);
    }

    /// The link or form control at (`x`, `y`) in page space, if it can be
    /// used. Form controls win over links beneath them.
    fn interact_hit(&mut self, page: usize, x: f32, y: f32) -> Option<Hit> {
        let doc = self.doc.clone()?;
        let cache = &mut self.tools.interact;
        cache.widgets.entry(page).or_insert_with(|| {
            doc.lock()
                .unwrap()
                .form_widgets_on(page)
                .unwrap_or_default()
        });
        let usable = |w: &&FormWidget| {
            !w.read_only
                && matches!(
                    w.kind,
                    FieldKind::Text
                        | FieldKind::Checkbox
                        | FieldKind::Radio
                        | FieldKind::ComboBox
                        | FieldKind::ListBox
                )
        };
        if let Some(w) = cache.widgets[&page]
            .iter()
            .filter(usable)
            .find(|w| w.rect.contains(x, y))
        {
            return Some(Hit::Control(w.clone()));
        }
        cache
            .links
            .entry(page)
            .or_insert_with(|| doc.lock().unwrap().page_links(page).unwrap_or_default());
        cache.links[&page]
            .iter()
            .find(|l| l.rect.contains(x, y))
            .map(|l| Hit::Link(l.target.clone()))
    }

    /// Interact mode, pointer moving over `page` at (`x`, `y`) pixels: show a
    /// hand over links and form controls.
    pub(super) fn page_hover(&mut self, page: usize, x: f32, y: f32) {
        if page >= self.page_count() || self.tools.tool != Some(Tool::Interact) {
            return;
        }
        let (px, py) = self.px_to_pt(page, x, y);
        let over = self.interact_hit(page, px, py).is_some();
        let w = self.window();
        if w.get_hover_hand() != over {
            w.set_hover_hand(over);
        }
    }

    /// Interact mode, click at (`x`, `y`) in page space on `page`.
    fn interact_click(&mut self, page: usize, x: f32, y: f32) {
        match self.interact_hit(page, x, y) {
            Some(Hit::Link(LinkTarget::Page(n))) => self.go_to_page(n),
            Some(Hit::Link(LinkTarget::Uri(uri))) => {
                if let Err(e) = kit::browser::open(&uri) {
                    self.show_message(
                        "Could not open the link",
                        &format!("{uri}\n\nOnly web addresses (http and https) are opened. {e}"),
                    );
                }
            }
            Some(Hit::Control(w)) => match w.kind {
                FieldKind::Checkbox => {
                    let on = !w.checked;
                    self.fill_field(&w, FieldValue::Checked(on));
                }
                FieldKind::Radio => {
                    if let Some(export) = w.export.clone() {
                        self.fill_field(&w, FieldValue::Choice(export));
                    }
                }
                FieldKind::Text => self.open_field_dialog(w, false),
                _ => self.open_field_dialog(w, true),
            },
            None => {}
        }
    }

    /// Put `value` in the field of `w`, as one undo step.
    fn fill_field(&mut self, w: &FormWidget, value: FieldValue) -> bool {
        let Some(doc) = self.doc.clone() else {
            return false;
        };
        let result = doc.lock().unwrap().set_fields(&[(w.name.as_str(), value)]);
        match result {
            Ok(()) => {
                self.page_edited(w.page);
                self.set_status("Form field filled in. Save to keep the value.");
                true
            }
            Err(e) => {
                self.show_message("Could not fill in the field", &e.to_string());
                false
            }
        }
    }

    /// A text or choice field was clicked: ask for its value.
    fn open_field_dialog(&mut self, w: FormWidget, choice: bool) {
        let win = self.window();
        win.set_field_title(w.name.as_str().into());
        win.set_field_choice(choice);
        win.set_field_multiline(w.multiline);
        let options: Vec<SharedString> = w.options.iter().map(|o| o.as_str().into()).collect();
        let selected = w
            .value
            .as_ref()
            .and_then(|v| w.options.iter().position(|o| o == v))
            .unwrap_or(0);
        win.set_field_options(Rc::new(VecModel::from(options)).into());
        win.set_field_selected(selected as i32);
        win.set_field_text(w.value.clone().unwrap_or_default().into());
        win.set_field_error(SharedString::new());
        win.set_show_field_dialog(true);
        self.tools.field_edit = Some(w);
    }

    /// OK in the field dialog.
    pub(super) fn field_ok(&mut self) {
        let win = self.window();
        let Some(w) = self.tools.field_edit.clone() else {
            return win.set_show_field_dialog(false);
        };
        let value = if win.get_field_choice() {
            match w.options.get(win.get_field_selected().max(0) as usize) {
                Some(o) => FieldValue::Choice(o.clone()),
                None => return win.set_show_field_dialog(false),
            }
        } else {
            FieldValue::Text(win.get_field_text().to_string())
        };
        win.set_show_field_dialog(false);
        self.tools.field_edit = None;
        self.fill_field(&w, value);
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
            Tool::Interact => {
                if click {
                    self.interact_click(page, ax, ay);
                }
            }
            Tool::Object => {
                let hit = self.object_at(page, ax, ay);
                let (pw, ph) = self.layout.sizes.get(page).copied().unwrap_or_default();
                let off_page = x1 < 0.0 || y1 < 0.0 || x1 > pw || y1 > ph;
                if click || hit.is_none() {
                    self.tools.object = hit;
                    self.rebuild_marks();
                } else if off_page {
                    self.tools.object = hit;
                    self.rebuild_marks();
                    self.show_message(
                        "Objects stay on their page",
                        &format!(
                            "Added text and signatures cannot be dragged to another page. \
                             To move one, select it, choose Edit > Cut ({0}X), go to the \
                             other page and choose Edit > Paste ({0}V).",
                            if cfg!(target_os = "macos") {
                                "⌘"
                            } else {
                                "Ctrl+"
                            }
                        ),
                    );
                } else if let Some((_, members, _)) = hit {
                    let (bx, by) = self.px_to_pt(page, x1, y1);
                    self.move_object(page, members, bx - ax, by - ay);
                }
            }
            Tool::Ibeam => {
                if click {
                    self.clear_selection();
                } else {
                    let b = self.px_to_pt(page, x1, y1);
                    self.select_flow(page, (ax, ay), b);
                }
            }
            Tool::AddText => {
                self.tools.text_point = Some((page, va.0, va.1));
                self.tools.text_edit = None;
                let w = self.window();
                w.set_add_text_editing(false);
                // New text starts empty, even after a cancelled add or an edit.
                w.set_add_text_text(SharedString::new());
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
            Tool::RedactText if !click => {
                let b = self.px_to_pt(page, x1, y1);
                self.select_flow(page, (ax, ay), b);
                let bars = std::mem::take(&mut self.tools.selection_rects);
                self.clear_selection();
                if bars.is_empty() {
                    return;
                }
                let n = bars.len();
                self.tools.redact_marks.extend(bars);
                self.sync_tool_flags();
                self.rebuild_marks();
                self.snapshot_marks();
                self.set_status(&format!(
                    "Marked {n} line{} for redaction",
                    if n == 1 { "" } else { "s" }
                ));
            }
            Tool::Redact | Tool::RedactText => {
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
                } else {
                    return;
                }
                self.sync_tool_flags();
                self.rebuild_marks();
                self.snapshot_marks();
            }
        }
    }

    /// The added text or signature on `page` at (`x`, `y`) in page space,
    /// the topmost one when they overlap.
    fn object_at(&self, page: usize, x: f32, y: f32) -> Option<(usize, Vec<usize>, Rect)> {
        let items = self
            .doc
            .as_ref()?
            .lock()
            .unwrap()
            .movable_items(page)
            .ok()?;
        items
            .into_iter()
            .rev()
            .find(|m| m.rect.contains(x, y))
            .map(|m| (page, m.members, m.rect))
    }

    /// Mouse down in Select Object mode: select what is under the pointer.
    pub(super) fn object_press(&mut self, page: usize, x: f32, y: f32) {
        if page >= self.page_count() {
            return;
        }
        let (px, py) = self.px_to_pt(page, x, y);
        if let Some(hit) = self.object_at(page, px, py) {
            self.tools.object = Some(hit);
            self.rebuild_marks();
        }
    }

    /// Double click in Select Object mode: edit the selected added text.
    pub(super) fn object_edit(&mut self) {
        let Some((page, members, rect)) = self.tools.object.clone() else {
            return;
        };
        let info = self
            .doc
            .as_ref()
            .and_then(|d| d.lock().unwrap().text_info(page, &members).ok().flatten());
        let Some(info) = info else { return };
        let font = font_index(&info.font);
        let w = self.window();
        w.set_add_text_text(info.text.into());
        w.set_add_text_font(font);
        w.set_add_text_size(format!("{}", (info.size * 10.0).round() / 10.0).into());
        w.set_add_text_color(
            format!(
                "{:02x}{:02x}{:02x}",
                info.color[0], info.color[1], info.color[2]
            )
            .into(),
        );
        w.set_add_text_error(SharedString::new());
        w.set_add_text_editing(true);
        self.tools.text_edit = Some((page, members, rect));
        w.set_show_add_text(true);
    }

    /// Put the selected added text or signature on the object clipboard.
    pub(super) fn object_copy(&self) -> bool {
        let Some((page, members, rect)) = self.tools.object.clone() else {
            return false;
        };
        let Some(doc) = self.doc.clone() else {
            return false;
        };
        let (vx, vy, w, h) = self.transform(page).rect_to_view(rect);
        let d = doc.lock().unwrap();
        let clip = match d.text_info(page, &members) {
            Ok(Some(info)) => ObjClip::Text { info, at: (vx, vy) },
            _ => match d.image_png(page, &members) {
                Ok(Some(png)) => ObjClip::Image {
                    png,
                    at: (vx, vy),
                    size: (w, h),
                },
                _ => return false,
            },
        };
        drop(d);
        OBJECT_CLIP.with(|c| *c.borrow_mut() = Some(clip));
        // Paste becomes available in every window.
        self.window().set_can_paste_object(true);
        for other in windows() {
            if let Ok(o) = other.try_borrow() {
                o.window().set_can_paste_object(true);
            }
        }
        self.set_status("Copied. Go to a page and choose Paste.");
        true
    }

    pub(super) fn object_cut(&mut self) {
        if self.object_copy() {
            self.object_delete();
            self.set_status("Cut. Go to a page and choose Paste.");
        }
    }

    /// Paste the object clipboard on the current page, where it was on its
    /// own page (kept inside this one). False when there is nothing to paste.
    pub(super) fn object_paste(&mut self) -> bool {
        let Some(clip) = OBJECT_CLIP.with(|c| c.borrow().clone()) else {
            return false;
        };
        let Some(doc) = self.doc.clone() else {
            return false;
        };
        let page = self.current.min(self.page_count().saturating_sub(1));
        let (pw, ph) = self.page_pts.get(page).copied().unwrap_or((612.0, 792.0));
        let t = self.transform(page);
        let result = {
            let mut d = doc.lock().unwrap();
            let existing = d.movable_items(page).unwrap_or_default();
            let before = existing.len();
            // A copy pasted where an object already is (such as onto its own
            // original) steps down and right so it can be seen.
            let tops: Vec<(f32, f32)> = existing
                .iter()
                .map(|m| {
                    let (x, y, _, _) = t.rect_to_view(m.rect);
                    (x, y)
                })
                .collect();
            let mut spot = match &clip {
                ObjClip::Text { at, .. } | ObjClip::Image { at, .. } => *at,
            };
            while tops
                .iter()
                .any(|(x, y)| (x - spot.0).abs() < 3.0 && (y - spot.1).abs() < 3.0)
            {
                spot = (spot.0 + PASTE_STEP, spot.1 + PASTE_STEP);
            }
            let at = &spot;
            let placed = match &clip {
                ObjClip::Image { png, size, .. } => {
                    let x = at.0.clamp(0.0, (pw - size.0).max(0.0));
                    let y = at.1.clamp(0.0, (ph - size.1).max(0.0));
                    d.add_image(
                        page,
                        t.rect_from_view((x, y), (x + size.0, y + size.1)),
                        png,
                    )
                }
                ObjClip::Text { info, .. } => {
                    let style = TextStyle {
                        font: font_name(&info.font).into(),
                        size: info.size,
                        color: info.color,
                        ..TextStyle::default()
                    };
                    let (x, y) = t.to_page(at.0, at.1 + info.size * 0.8);
                    d.add_text(page, x, y, &info.text, &style).and_then(|()| {
                        // Line its box up with where the copy was, inside the page.
                        let items = d.movable_items(page)?;
                        let Some(new) = items.last() else {
                            return Ok(());
                        };
                        let (vx, vy, w, h) = t.rect_to_view(new.rect);
                        let tx = at.0.clamp(0.0, (pw - w).max(0.0));
                        let ty = at.1.clamp(0.0, (ph - h).max(0.0));
                        let (ax, ay) = t.to_page(vx, vy);
                        let (bx, by) = t.to_page(tx, ty);
                        d.move_objects(page, &new.members, bx - ax, by - ay)
                    })
                }
            };
            placed.and_then(|()| {
                let items = d.movable_items(page)?;
                Ok((items.len() > before)
                    .then(|| items.into_iter().last())
                    .flatten())
            })
        };
        match result {
            Ok(new) => {
                self.page_edited(page);
                self.tools.object = new.map(|m| (page, m.members, m.rect));
                self.rebuild_marks();
                self.set_status(&format!("Pasted on page {}", page + 1));
            }
            Err(e) => self.show_message("Could not paste", &e.to_string()),
        }
        true
    }

    /// Delete the selected added text or signature.
    pub(super) fn object_delete(&mut self) -> bool {
        let Some((page, members, _)) = self.tools.object.take() else {
            return false;
        };
        let Some(doc) = self.doc.clone() else {
            return false;
        };
        let result = doc.lock().unwrap().remove_objects(page, &members);
        match result {
            Ok(()) => {
                self.page_edited(page);
                self.rebuild_marks();
                self.set_status("Deleted");
            }
            Err(e) => self.show_message("Could not delete it", &e.to_string()),
        }
        true
    }

    fn move_object(&mut self, page: usize, members: Vec<usize>, dx: f32, dy: f32) {
        let Some(doc) = self.doc.clone() else { return };
        let result = doc.lock().unwrap().move_objects(page, &members, dx, dy);
        match result {
            Ok(()) => {
                self.page_edited(page);
                // Select it again, where it is now.
                self.tools.object = self
                    .doc
                    .as_ref()
                    .and_then(|d| d.lock().unwrap().movable_items(page).ok())
                    .and_then(|items| items.into_iter().find(|m| m.members == members))
                    .map(|m| (page, m.members, m.rect));
                self.rebuild_marks();
                self.set_status("Moved. Save to keep it.");
            }
            Err(e) => self.show_message("Could not move it", &e.to_string()),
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
        self.selection_done();
    }

    /// I-beam selection: the text flowing from the character nearest
    /// (`ax`, `ay`) to the one nearest (`bx`, `by`), in PDF page space.
    fn select_flow(&mut self, page: usize, a: (f32, f32), b: (f32, f32)) {
        let chars = self.chars_of(page).to_vec();
        let nearest = |(x, y): (f32, f32)| {
            chars
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let dx = (c.rect.left - x).max(x - c.rect.right).max(0.0);
                    let dy = (c.rect.bottom - y).max(y - c.rect.top).max(0.0);
                    (i, dx * dx + 16.0 * dy * dy)
                })
                .min_by(|p, q| p.1.total_cmp(&q.1))
                .map(|p| p.0)
        };
        let (Some(i), Some(j)) = (nearest(a), nearest(b)) else {
            return self.clear_selection();
        };
        let picked = &chars[i.min(j)..=i.max(j)];
        let rects = merge_runs(picked);
        let Some(bounds) = rects.iter().copied().reduce(|u, r| u.union(&r)) else {
            return self.clear_selection();
        };
        self.tools.selection_text =
            pumapdf_core::text::join_lines(&pumapdf_core::text::group_lines(picked));
        self.tools.selection_rects = rects.into_iter().map(|r| (page, r)).collect();
        self.tools.region = Some((page, bounds));
        self.selection_done();
    }

    fn selection_done(&mut self) {
        self.sync_tool_flags();
        self.rebuild_marks();
        if self.tools.tool == Some(Tool::RedactText) {
            return; // the text becomes redaction bars, not a selection
        }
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
            self.apply_thumb_filter();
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
        self.apply_thumb_filter();
        if let Some((p, rects)) = self.tools.hits.get(self.tools.hit).cloned() {
            // The page with the current match is the selected page.
            self.anchor = p;
            self.set_selection(BTreeSet::from([p]));
            self.scroll_thumb_into_view(p);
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
        if rects.is_empty() {
            return;
        }
        self.tools.redact_marks.extend(rects);
        self.clear_selection();
        self.snapshot_marks();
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
        self.snapshot_marks();
        self.set_status(&format!(
            "Marked {n} match{} for redaction",
            if n == 1 { "" } else { "es" }
        ));
    }

    pub(super) fn clear_redaction_marks(&mut self) {
        if self.tools.redact_marks.is_empty() {
            return;
        }
        self.tools.redact_marks.clear();
        self.tools.redact_texts.clear();
        self.sync_tool_flags();
        self.rebuild_marks();
        self.snapshot_marks();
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
        let password = self.password.clone();
        let tx = self.tasks_tx.clone();
        let Some(doc) = self.doc.clone() else { return };
        self.set_status("Applying the redactions and checking the result…");
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<Vec<u8>> {
                let bytes = doc.lock().unwrap().to_bytes()?;
                let redacted = pumapdf_redact::redact_with_report(&bytes, &areas, &options)?;
                pumapdf_redact::verify(&redacted.bytes, &areas, &texts)?.ensure()?;
                // A protected document is written protected again.
                let out = match &password {
                    Some(pw) => pumapdf_redact::protect::encrypt(&redacted.bytes, pw, "")?,
                    None => redacted.bytes.clone(),
                };
                let tmp = path.with_extension("pdf.pumapdf-tmp");
                std::fs::write(&tmp, &out)?;
                std::fs::rename(&tmp, &path)?;
                Ok(redacted.bytes)
            })();
            let _ = tx.send(match result {
                Ok(bytes) => TaskMsg::Redacted(path, bytes),
                Err(e) => TaskMsg::Failed(format!("Redaction was not saved: {e:#}")),
            });
        });
    }

    /// The redacting save finished: show the saved, redacted document.
    /// Returns whether it worked.
    pub(super) fn redacted(&mut self, path: PathBuf, bytes: Vec<u8>) -> bool {
        match Document::from_bytes(bytes, None) {
            Ok(doc) => {
                let n = self.tools.redact_marks.len();
                let password = self.password.take();
                let (current, scroll) = (self.current, self.window().get_scroll_y());
                self.remember_dir(&path);
                self.load(Some(doc), Some(path.clone()));
                self.password = password;
                self.go_to_page(current.min(self.page_count().saturating_sub(1)));
                self.window().set_scroll_y(scroll);
                self.refresh_view();
                self.set_status(&format!(
                    "Saved {} with {n} redaction{} applied. The check found none of the redacted text.",
                    self.file_name(),
                    if n == 1 { "" } else { "s" },
                ));
                true
            }
            Err(e) => {
                self.show_message("Could not open the redacted file", &e.to_string());
                false
            }
        }
    }

    // ---- Free text and signatures ----

    pub(super) fn add_text_ok(&mut self) {
        let w = self.window();
        let editing = self.tools.text_edit.clone();
        let Some((page, vx, vy)) = editing
            .as_ref()
            .map(|(p, _, _)| (*p, 0.0, 0.0))
            .or(self.tools.text_point)
        else {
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
        let font = FONTS[w.get_add_text_font().clamp(0, 4) as usize];
        let style = TextStyle {
            font: font.into(),
            size,
            color,
            ..TextStyle::default()
        };
        // The click is the top left of the text; the engine wants the
        // baseline, which is lower on the page as displayed.
        let (x, y) = match &editing {
            Some((_, _, old)) => (old.left, old.top - size * 0.8),
            None => self.transform(page).to_page(vx, vy + size * 0.8),
        };
        let result = self.doc.as_ref().map(|d| {
            let mut d = d.lock().unwrap();
            if let Some((_, members, _)) = &editing {
                d.remove_objects(page, members)?;
            }
            d.add_text(page, x, y, &text, &style)
        });
        match result {
            Some(Ok(())) => {
                w.set_show_add_text(false);
                w.set_add_text_text(SharedString::new());
                self.tools.text_edit = None;
                self.tools.object = None;
                // An edited text goes back where its top left was.
                if let Some((_, _, old)) = editing {
                    let doc = self.doc.clone().unwrap();
                    let mut d = doc.lock().unwrap();
                    if let Some(new) = d
                        .movable_items(page)
                        .ok()
                        .and_then(|i| i.into_iter().last())
                    {
                        let _ = d.move_objects(
                            page,
                            &new.members,
                            old.left - new.rect.left,
                            old.top - new.rect.top,
                        );
                    }
                }
                self.page_edited(page);
                self.set_status("Text saved. Save the file to keep it.");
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
                self.hold_history = true;
                for p in pages {
                    self.page_edited(p);
                }
                self.hold_history = false;
                self.snapshot();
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
        // A lookup from an earlier visit must not fill in this one.
        self.model_lookup.cancel();
        w.set_ai_loading(false);
        show_model_choices(&w, kit::ai::ModelChoices::from_result(Ok(vec![]), ""));
        w.set_ai_status("".into());
        let ai = &self.settings.ai;
        w.set_ai_provider(match ai.provider {
            Provider::OpenAiCompatible => 0,
            Provider::Anthropic => 1,
            Provider::KiroCli => 2,
        });
        // For Kiro CLI the Endpoint row holds the path to kiro-cli.
        w.set_ai_base_url(
            if ai.provider == Provider::KiroCli {
                ai.cli_path.clone()
            } else {
                ai.base_url.clone()
            }
            .into(),
        );
        w.set_ai_model(ai.model.clone().into());
        w.set_ai_key(ai.api_key.clone().into());
    }

    /// List the models at the service typed in Settings, for the Model popup.
    /// The lookup runs in the background; only the newest one is shown. Nobody
    /// is asked until a service is set up (see [`lookup_target`]).
    pub(super) fn start_ai_lookup(&self) {
        let w = self.window();
        if provider_at(w.get_ai_provider()) == Provider::KiroCli {
            self.start_kiro_lookup();
            return;
        }
        let typed = AiConfig {
            provider: provider_at(w.get_ai_provider()),
            base_url: w.get_ai_base_url().trim().to_string(),
            api_key: w.get_ai_key().trim().to_string(),
            ..AiConfig::default()
        };
        let Some((endpoint, key)) = lookup_target(&typed) else {
            self.model_lookup.cancel();
            w.set_ai_loading(false);
            show_model_choices(&w, kit::ai::ModelChoices::from_result(Ok(vec![]), ""));
            w.set_ai_status("".into());
            return;
        };
        w.set_ai_loading(true);
        let weak = self.w.clone();
        self.model_lookup.start(&endpoint, &key, move |result| {
            let _ = weak.upgrade_in_event_loop(move |w| {
                // The model may have been typed or picked while the lookup ran.
                let current = w.get_ai_model();
                show_model_choices(&w, kit::ai::ModelChoices::from_result(result, &current));
                w.set_ai_loading(false);
            });
        });
    }

    /// List the models `kiro-cli` offers, in the background. Only run when a
    /// kiro-cli is found, so opening Settings never starts anything else.
    fn start_kiro_lookup(&self) {
        let w = self.window();
        self.model_lookup.cancel();
        let path = w.get_ai_base_url().trim().to_string();
        if pumapdf_ai::find_kiro_cli(&path).is_err() {
            w.set_ai_loading(false);
            show_model_choices(&w, kit::ai::ModelChoices::from_result(Ok(vec![]), ""));
            w.set_ai_status(
                if path.is_empty() {
                    "kiro-cli was not found. Install Kiro CLI or enter its path."
                } else {
                    "kiro-cli was not found at that path."
                }
                .into(),
            );
            w.set_ai_status_is_error(true);
            return;
        }
        w.set_ai_loading(true);
        let weak = self.w.clone();
        std::thread::spawn(move || {
            let result = pumapdf_ai::list_kiro_models(&path);
            let _ = weak.upgrade_in_event_loop(move |w| {
                // The user may have switched service while the lookup ran.
                if provider_at(w.get_ai_provider()) != Provider::KiroCli {
                    return;
                }
                let current = w.get_ai_model();
                match result {
                    Ok(models) => {
                        show_model_choices(
                            &w,
                            kit::ai::ModelChoices::from_result(Ok(models), &current),
                        );
                    }
                    Err(e) => {
                        show_model_choices(&w, kit::ai::ModelChoices::from_result(Ok(vec![]), ""));
                        w.set_ai_status(e.to_string().into());
                        w.set_ai_status_is_error(true);
                    }
                }
                w.set_ai_loading(false);
            });
        });
    }

    /// The Service dropdown changed: picking Anthropic fills in its address
    /// (an address the user typed stays). The Endpoint row holds a URL for the
    /// web services and the path to kiro-cli for Kiro CLI, so it is swapped for
    /// the saved value of the other kind when the service changes between them.
    pub(super) fn fill_in_service_endpoint(&self, index: i32) {
        let w = self.window();
        let typed = w.get_ai_base_url().trim().to_string();
        let looks_like_url = typed.to_ascii_lowercase().starts_with("http");
        let saved = &self.settings.ai;
        let endpoint = if provider_at(index) == Provider::KiroCli {
            if typed.is_empty() || looks_like_url {
                saved.cli_path.clone()
            } else {
                typed
            }
        } else {
            let url = if typed.is_empty() || !looks_like_url {
                saved.base_url.clone()
            } else {
                typed
            };
            kit::ai::endpoint_for_service(&url, provider_at(index) == Provider::Anthropic)
        };
        w.set_ai_base_url(endpoint.into());
    }

    pub(super) fn read_ai_settings(&mut self) {
        let w = self.window();
        let ai = &mut self.settings.ai;
        ai.provider = provider_at(w.get_ai_provider());
        let endpoint = w.get_ai_base_url().trim().to_string();
        if ai.provider == Provider::KiroCli {
            ai.cli_path = endpoint;
        } else {
            ai.base_url = endpoint;
        }
        ai.model = w.get_ai_model().trim().to_string();
        ai.api_key = w.get_ai_key().trim().to_string();
        self.sync_tool_flags();
    }
}

/// The service chosen in the Settings dropdown (0 OpenAI-compatible, 1 Anthropic,
/// 2 Kiro CLI).
fn provider_at(index: i32) -> Provider {
    match index {
        1 => Provider::Anthropic,
        2 => Provider::KiroCli,
        _ => Provider::OpenAiCompatible,
    }
}

/// Fill the Model popup (or put the text field back) and the status line.
fn show_model_choices(w: &MainWindow, choices: kit::ai::ModelChoices) {
    w.set_ai_model_index(choices.index());
    let models: Vec<SharedString> = choices.models.iter().map(SharedString::from).collect();
    w.set_ai_models(slint::ModelRc::new(VecModel::from(models)));
    w.set_ai_status(choices.status.into());
    w.set_ai_status_is_error(choices.is_error);
}

/// Where the Model popup's list comes from: the address (the service's own
/// when none is typed) and the key (from the environment when none is typed),
/// or `None` when no AI service is set up, so that opening Settings never
/// contacts a service the user hasn't chosen.
pub fn lookup_target(ai: &AiConfig) -> Option<(String, String)> {
    // Kiro CLI has no web address; its models come from the program itself.
    (ai.provider != Provider::KiroCli && ai_ready(ai))
        .then(|| (ai.effective_base_url().to_string(), ai.resolve_key()))
}

/// Whether an AI service is set up: a key (here or in the environment), or
/// a custom URL such as a local Ollama server. For Kiro CLI, that kiro-cli
/// can be found (it may be logged in, so no key is needed).
pub fn ai_ready(ai: &AiConfig) -> bool {
    if ai.provider == Provider::KiroCli {
        return pumapdf_ai::find_kiro_cli(&ai.cli_path).is_ok();
    }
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

/// What Cut or Copy took in Select Object mode, shared by all windows.
#[derive(Clone)]
enum ObjClip {
    /// Added text, with its top left in view points on its page.
    Text {
        info: pumapdf_core::TextInfo,
        at: (f32, f32),
    },
    /// A signature: PNG, top left and size in view points.
    Image {
        png: Vec<u8>,
        at: (f32, f32),
        size: (f32, f32),
    },
}

thread_local! {
    static OBJECT_CLIP: RefCell<Option<ObjClip>> = const { RefCell::new(None) };
}

pub(super) fn has_object_clip() -> bool {
    OBJECT_CLIP.with(|c| c.borrow().is_some())
}

/// How far a pasted copy steps from an object at the same spot, in points.
const PASTE_STEP: f32 = 12.0;

/// The Add Text dialog's fonts, in its order.
const FONTS: [&str; 5] = [
    "helvetica",
    "helvetica-bold",
    "times",
    "times-bold",
    "courier",
];

/// The Add Text dialog's font for a font name stored in the PDF.
fn font_index(pdf_name: &str) -> i32 {
    let name = pdf_name.to_lowercase();
    let bold = name.contains("bold");
    match (name.contains("courier"), name.contains("times"), bold) {
        (true, _, _) => 4,
        (_, true, true) => 3,
        (_, true, false) => 2,
        (_, _, true) => 1,
        _ => 0,
    }
}

fn font_name(pdf_name: &str) -> &'static str {
    FONTS[font_index(pdf_name) as usize]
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
