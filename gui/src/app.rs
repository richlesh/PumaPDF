// SPDX-License-Identifier: AGPL-3.0-or-later
//! The main window's controller: opening and saving documents, the page
//! view, thumbnails and selection, and the page tools (PNG export, split,
//! extract and remove).

use crate::layout::{self, Layout};
use crate::license_mgr::{self, Settings, NAG_EVERY};
use crate::render::{Job, Kind, Renderer, SharedDoc};
use glowingcat_rust_kit as kit;
use pumapdf_core::{pages, Document};
use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

slint::include_modules!();

#[path = "dropping.rs"]
mod dropping;
#[path = "ocr_tool.rs"]
mod ocr_tool;
#[path = "tools.rs"]
mod tools;

/// Pages beyond the visible band, in view heights, that are rendered ahead.
const PRELOAD_VIEWS: f32 = 1.0;
/// Rendered pages further than this many pages from the visible band are
/// dropped to save memory.
const KEEP_PAGES: usize = 4;
/// Largest bitmap side PumaPDF renders, in pixels.
const MAX_BITMAP_SIDE: f32 = 12_000.0;

/// What to do once the user has dealt with unsaved changes.
#[derive(Clone, Debug)]
enum After {
    OpenPath(PathBuf),
    CloseWindow,
    Close,
    Quit,
}

/// Results of background page tools.
enum TaskMsg {
    Done(String),
    Failed(String),
    /// A verified redacted PDF, already written to the path.
    Redacted(PathBuf, Vec<u8>),
    /// Text to show in the result dialog: title and text.
    Result(String, String),
    /// OCR finished: the pages that got a text layer, pages skipped because
    /// they have text, words added, and the error that stopped it, if any.
    Ocred {
        pages: Vec<usize>,
        skipped: usize,
        words: usize,
        error: Option<String>,
    },
}

pub struct Ctl {
    w: slint::Weak<MainWindow>,
    pub settings: Settings,
    doc: Option<SharedDoc>,
    path: Option<PathBuf>,
    dirty: bool,
    page_pts: Vec<(f32, f32)>,
    layout: Layout,
    zoom: f32,
    fit_width: bool,
    generation: u64,
    /// The scale each page's bitmap was rendered at, if it has one.
    page_scale: Vec<Option<f32>>,
    pages: Rc<VecModel<PageItem>>,
    thumbs: Rc<VecModel<ThumbItem>>,
    selection: BTreeSet<usize>,
    anchor: usize,
    current: usize,
    renderer: Renderer,
    tasks_tx: Sender<TaskMsg>,
    tasks_rx: Receiver<TaskMsg>,
    after_unsaved: Option<After>,
    tools: tools::ToolState,
    /// Page space to displayed page, per page (handles `/Rotate`).
    transforms: Vec<pumapdf_core::PageTransform>,
    /// The password of a protected document. It is held decrypted in memory
    /// and encrypted again with this password when saved.
    password: Option<String>,
    /// A protected file waiting for its password.
    password_path: Option<PathBuf>,
    /// Highlight colors changed in the open Settings dialog, not yet saved.
    hl_pending: Option<kit::highlight::UserHighlight>,
    /// The document after each edit, for Undo and Redo.
    history: Vec<Snap>,
    /// The entry of `history` that is on screen.
    hpos: usize,
    /// The entry that matches the file on disk.
    saved_at: Option<usize>,
    /// Set while one user action edits several pages, so it is one undo step.
    hold_history: bool,
    /// A save waiting on the redaction warning: where to, and what next.
    redact_save: Option<(PathBuf, Option<After>)>,
    /// What to do once a redacting save has finished.
    after_redact: Option<After>,
    /// Files dragged onto the window from the desktop.
    drops: dropping::DropState,
    /// The lookup of the AI service's models for the Settings dialog.
    model_lookup: kit::ai::ModelLookup,
}

/// One undo step: the PDF and the redaction marks not yet applied. Steps
/// that only change marks share the PDF bytes of the step before.
struct Snap {
    pdf: Rc<Vec<u8>>,
    marks: Vec<(usize, pumapdf_core::Rect)>,
    texts: Vec<String>,
}

/// Undo steps kept.
const MAX_HISTORY: usize = 20;

type Shared = Rc<RefCell<Ctl>>;

// ---- Windows ----
//
// Each window shows one document and has its own controller. They share the
// settings: a change in one is copied to the others (`share_settings`).

thread_local! {
    /// The titles for the Window menu, one model shared by all windows.
    static WINDOW_NAMES: Rc<VecModel<SharedString>> = Rc::new(VecModel::default());
    /// The open windows. Holding the window keeps it alive.
    static WINDOWS: RefCell<Vec<(MainWindow, Shared)>> = const { RefCell::new(Vec::new()) };
    /// The window the user last used, for the macOS app menu.
    static ACTIVE: RefCell<std::rc::Weak<RefCell<Ctl>>> = const { RefCell::new(std::rc::Weak::new()) };
}

fn windows() -> Vec<Shared> {
    WINDOWS.with(|w| w.borrow().iter().map(|(_, c)| c.clone()).collect())
}

/// Rebuild the Window menu of every window: the titles, and which is which.
fn refresh_window_menus() {
    WINDOWS.with(|ws| {
        let ws = ws.borrow();
        let names: Vec<SharedString> = ws
            .iter()
            .map(|(w, _)| {
                let t = w.get_doc_title();
                if t.is_empty() {
                    "Untitled".into()
                } else if w.get_dirty() {
                    format!("{t} — Edited").into()
                } else {
                    t
                }
            })
            .collect();
        WINDOW_NAMES.with(|m| {
            if m.iter().ne(names.iter().cloned()) {
                m.set_vec(names);
            }
        });
        for (i, (w, _)) in ws.iter().enumerate() {
            w.set_window_index(i as i32);
        }
    });
}

/// Bring a window to the front and give it the keyboard.
fn raise(w: &MainWindow) {
    let _ = w.show();
    use slint::winit_030::WinitWindowAccessor;
    w.window().with_winit_window(|ww| ww.focus_window());
}

/// The Window menu's commands for the window `c`.
fn window_command(c: &Shared, command: i32) {
    let w = c.borrow().window();
    match command {
        0 => w.window().set_minimized(true),
        1 => {
            let max = w.window().is_maximized();
            w.window().set_maximized(!max);
        }
        2 | 3 => {
            let all = windows();
            if let Some(i) = all.iter().position(|o| Rc::ptr_eq(o, c)) {
                let n = all.len();
                let next = if command == 2 {
                    (i + 1) % n
                } else {
                    (i + n - 1) % n
                };
                choose_window(next);
            }
        }
        _ => {}
    }
}

/// Bring window number `i` (as listed in the Window menu) to the front.
fn choose_window(i: usize) {
    let Some(c) = windows().get(i).cloned() else {
        return;
    };
    let w = c.borrow().window();
    if w.window().is_minimized() {
        w.window().set_minimized(false);
    }
    raise(&w);
    set_active(&c);
}

fn set_active(c: &Shared) {
    ACTIVE.with(|a| *a.borrow_mut() = Rc::downgrade(c));
}

fn active() -> Option<Shared> {
    ACTIVE
        .with(|a| a.borrow().upgrade())
        .or_else(|| windows().into_iter().next())
}

/// Open a new, empty window, a little below and right of the active one.
fn new_window() -> Option<Shared> {
    let from = active();
    let settings = from
        .as_ref()
        .and_then(|c| c.try_borrow().ok().map(|c| c.settings.clone()))
        .unwrap_or_else(Settings::load);
    let (w, c) = build(settings).ok()?;
    if let Some(from) = from.as_ref().and_then(|c| c.try_borrow().ok()) {
        let fw = from.window();
        let p = fw.window().position();
        let s = fw.window().size();
        w.window().set_size(s);
        w.window()
            .set_position(slint::PhysicalPosition::new(p.x + 30, p.y + 30));
    }
    w.show().ok()?;
    WINDOWS.with(|ws| ws.borrow_mut().push((w, c.clone())));
    set_active(&c);
    refresh_window_menus();
    Some(c)
}

/// Close `c`'s window. The last window quits the app.
fn close_window(c: &Shared) {
    let w = c.borrow().window();
    let _ = w.hide();
    WINDOWS.with(|ws| ws.borrow_mut().retain(|(_, o)| !Rc::ptr_eq(o, c)));
    refresh_window_menus();
    if windows().is_empty() {
        #[cfg(not(test))]
        let _ = c.borrow().settings.save();
        let _ = slint::quit_event_loop();
    }
}

/// Quit: ask about each window with unsaved changes in turn.
fn quit_all() {
    for c in windows() {
        if ask_unsaved(&c, After::Quit) {
            // Bring the window that asks to the front.
            raise(&c.borrow().window());
            return;
        }
    }
    #[cfg(not(test))]
    if let Some(c) = active() {
        let _ = c.borrow().settings.save();
    }
    let _ = slint::quit_event_loop();
}

/// Open `path` in `c` when it shows no document, else in a new window.
fn open_somewhere(c: &Shared, path: PathBuf) {
    if c.borrow().doc.is_none() {
        open_path(c, path);
    } else if let Some(n) = new_window() {
        open_path(&n, path);
    }
}

impl Ctl {
    fn window(&self) -> MainWindow {
        self.w.upgrade().expect("main window")
    }

    fn file_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled.pdf".into())
    }

    fn stem(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "document".into())
    }

    fn start_dir(&self) -> Option<PathBuf> {
        let dir = PathBuf::from(&self.settings.last_dir);
        dir.is_dir().then_some(dir)
    }

    fn remember_dir(&mut self, path: &Path) {
        if let Some(dir) = path.parent() {
            self.settings.last_dir = dir.to_string_lossy().into_owned();
        }
        self.share_settings();
    }

    /// Copy this window's settings to the other windows, and show any
    /// change of theme, font size, highlight or license there.
    pub(super) fn share_settings(&self) {
        for other in windows() {
            if std::ptr::eq(other.as_ptr(), self) {
                continue;
            }
            let Ok(mut o) = other.try_borrow_mut() else {
                continue;
            };
            o.settings = self.settings.clone();
            let w = o.window();
            if !w.get_show_settings() {
                apply_appearance(&w, &o.settings);
            }
            w.set_licensed(o.settings.is_licensed());
        }
    }

    fn page_count(&self) -> usize {
        self.page_pts.len()
    }

    fn show_message(&self, title: &str, text: &str) {
        let w = self.window();
        w.set_message_title(title.into());
        w.set_message_text(text.into());
        w.set_show_message(true);
    }

    fn set_status(&self, text: &str) {
        self.window().set_status(text.into());
    }

    fn update_title(&self) {
        let w = self.window();
        w.set_doc_loaded(self.doc.is_some());
        w.set_doc_title(if self.doc.is_some() {
            self.file_name().into()
        } else {
            SharedString::new()
        });
        w.set_dirty(self.dirty);
        w.set_page_count(self.page_count() as i32);
        refresh_window_menus();
    }

    /// Physical pixels per point for page bitmaps at the current zoom.
    fn page_scale_now(&self) -> f32 {
        let sf = self.window().window().scale_factor();
        self.zoom * layout::PX_PER_PT * sf
    }

    /// Make `doc` the open document (or close it with `None`).
    fn load(&mut self, doc: Option<Document>, path: Option<PathBuf>) {
        self.doc = doc.map(|d| Arc::new(Mutex::new(d)));
        self.path = path;
        self.password = None;
        self.dirty = false;
        self.history.clear();
        self.hpos = 0;
        self.saved_at = None;
        self.snapshot();
        self.saved_at = Some(self.hpos);
        self.selection.clear();
        self.selection_changed();
        self.anchor = 0;
        self.current = 0;
        self.tools_reset();
        self.reload_pages();
        self.window().set_scroll_y(0.0);
        self.window().set_thumbs_scroll_y(0.0);
        self.refresh_view();
    }

    /// Record the document as it is now as a new undo step.
    pub(super) fn snapshot(&mut self) {
        if self.hold_history {
            return;
        }
        let Some(doc) = self.doc.clone() else {
            self.history.clear();
            self.sync_history_flags();
            return;
        };
        let Ok(bytes) = doc.lock().unwrap().to_bytes() else {
            return;
        };
        self.push_snap(Rc::new(bytes));
    }

    /// Record a change to the redaction marks as a new undo step.
    pub(super) fn snapshot_marks(&mut self) {
        if self.doc.is_none() {
            return;
        }
        let Some(pdf) = self.history.get(self.hpos).map(|s| s.pdf.clone()) else {
            return self.snapshot();
        };
        self.push_snap(pdf);
        self.dirty = self.saved_at != Some(self.hpos);
        self.update_title();
    }

    fn push_snap(&mut self, pdf: Rc<Vec<u8>>) {
        let keep = if self.history.is_empty() {
            0
        } else {
            self.hpos + 1
        };
        self.history.truncate(keep);
        if self.saved_at.is_some_and(|s| s >= keep) {
            self.saved_at = None;
        }
        self.history.push(Snap {
            pdf,
            marks: self.tools.redact_marks.clone(),
            texts: self.tools.redact_texts.clone(),
        });
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
            self.saved_at = self.saved_at.and_then(|s| s.checked_sub(1));
        }
        self.hpos = self.history.len() - 1;
        self.sync_history_flags();
    }

    fn sync_history_flags(&self) {
        let w = self.window();
        w.set_can_undo(self.doc.is_some() && self.hpos > 0);
        w.set_can_redo(self.doc.is_some() && self.hpos + 1 < self.history.len());
    }

    /// Move `delta` steps through the history (-1 undoes, 1 redoes).
    fn step_history(&mut self, delta: isize) {
        let Some(to) = self.hpos.checked_add_signed(delta) else {
            return;
        };
        if to >= self.history.len() || self.doc.is_none() {
            return;
        }
        let same_pdf = Rc::ptr_eq(&self.history[to].pdf, &self.history[self.hpos].pdf);
        if !same_pdf {
            match Document::from_bytes(self.history[to].pdf.to_vec(), None) {
                Ok(doc) => self.doc = Some(Arc::new(Mutex::new(doc))),
                Err(e) => return self.show_message("Could not undo", &e.to_string()),
            }
        }
        self.hpos = to;
        self.dirty = self.saved_at != Some(to);
        if !same_pdf {
            self.selection.clear();
            self.selection_changed();
            self.tools_reset();
            self.reload_pages();
            self.go_to_page(self.current.min(self.page_count().saturating_sub(1)));
        }
        self.tools.redact_marks = self.history[to].marks.clone();
        self.tools.redact_texts = self.history[to].texts.clone();
        self.sync_tool_flags();
        self.rebuild_marks();
        self.sync_history_flags();
        self.update_title();
        self.set_status(if delta < 0 { "Undone" } else { "Redone" });
    }

    /// Re-read page sizes after the document changed, and rebuild the page
    /// and thumbnail models.
    fn reload_pages(&mut self) {
        self.generation += 1;
        (self.page_pts, self.transforms) = match &self.doc {
            Some(doc) => {
                let doc = doc.lock().unwrap();
                (0..doc.page_count())
                    .map(|i| {
                        let size = doc.page_size(i).unwrap_or((612.0, 792.0));
                        let t = doc
                            .page_transform(i)
                            .unwrap_or_else(|_| pumapdf_core::PageTransform::upright(size.1));
                        (size, t)
                    })
                    .unzip()
            }
            None => (Vec::new(), Vec::new()),
        };
        self.renderer
            .set_document(self.doc.clone(), self.generation);
        if self.fit_width {
            self.zoom = layout::fit_width_zoom(&self.page_pts, self.window().get_view_width());
        }
        self.layout = layout::layout(&self.page_pts, self.zoom);
        self.page_scale = vec![None; self.page_count()];
        let rows: Vec<PageItem> = self
            .layout
            .ys
            .iter()
            .zip(&self.layout.sizes)
            .map(|(&y, &(width, height))| PageItem {
                y,
                width,
                height,
                image: Image::default(),
            })
            .collect();
        self.pages.set_vec(rows);
        let sf = self.window().window().scale_factor();
        let mut thumb_jobs = Vec::new();
        let thumbs: Vec<ThumbItem> = self
            .page_pts
            .iter()
            .enumerate()
            .map(|(i, &pt)| {
                let (width, height) = layout::thumb_size(pt);
                thumb_jobs.push(Job {
                    page: i,
                    scale: width * sf / pt.0.max(1.0),
                    kind: Kind::Thumb,
                });
                ThumbItem {
                    width,
                    height,
                    image: Image::default(),
                    selected: self.selection.contains(&i),
                    hidden: self.thumb_hidden(i),
                }
            })
            .collect();
        self.thumbs.set_vec(thumbs);
        self.renderer.push_thumbs(thumb_jobs);
        self.current = self.current.min(self.page_count().saturating_sub(1));
        self.push_layout_to_window();
        self.update_title();
        self.tools.chars.clear();
        self.tools.interact = Default::default();
        self.rebuild_marks();
    }

    fn push_layout_to_window(&self) {
        let w = self.window();
        w.set_doc_width(self.layout.width);
        w.set_doc_height(self.layout.height);
        w.set_zoom_percent((self.zoom * 100.0).round() as i32);
        w.set_fit_width(self.fit_width);
    }

    /// Change the zoom, keeping the same spot of the current page at the top.
    fn set_zoom(&mut self, zoom: f32, fit_width: bool) {
        let zoom = zoom.clamp(layout::MIN_ZOOM, layout::MAX_ZOOM);
        self.fit_width = fit_width;
        if self.page_count() == 0 {
            self.zoom = zoom;
            self.push_layout_to_window();
            return;
        }
        let w = self.window();
        let top = -w.get_scroll_y();
        let cur = self.layout.current(top, w.get_view_height());
        let (_, h) = self.layout.sizes[cur];
        let frac = ((top - self.layout.ys[cur]) / h.max(1.0)).clamp(-0.1, 1.0);
        self.zoom = zoom;
        self.layout = layout::layout(&self.page_pts, zoom);
        for (i, (&y, &(width, height))) in self.layout.ys.iter().zip(&self.layout.sizes).enumerate()
        {
            // Keep the old bitmap, stretched, until the new one arrives.
            let mut row = self.pages.row_data(i).unwrap();
            row.y = y;
            row.width = width;
            row.height = height;
            self.pages.set_row_data(i, row);
        }
        self.push_layout_to_window();
        self.rebuild_marks();
        let new_top = self.layout.ys[cur] + frac * self.layout.sizes[cur].1;
        w.set_scroll_y(-self.clamp_scroll(new_top));
        self.refresh_view();
    }

    fn clamp_scroll(&self, top: f32) -> f32 {
        let max = (self.layout.height - self.window().get_view_height()).max(0.0);
        top.clamp(0.0, max)
    }

    /// After a scroll, resize or zoom: queue the bitmaps the view needs, drop
    /// far-away ones, and update the current page.
    fn refresh_view(&mut self) {
        let w = self.window();
        let count = self.page_count();
        if count == 0 {
            w.set_current_page(0);
            return;
        }
        if self.fit_width {
            let z = layout::fit_width_zoom(&self.page_pts, w.get_view_width());
            if (z - self.zoom).abs() > 0.002 {
                return self.set_zoom(z, true);
            }
        }
        let top = -w.get_scroll_y();
        let height = w.get_view_height();
        let visible = self.layout.visible(top, height);
        let ahead = self.layout.visible(
            top - height * PRELOAD_VIEWS,
            height * (1.0 + 2.0 * PRELOAD_VIEWS),
        );
        let scale = self.page_scale_now();
        let mut jobs = Vec::new();
        let wanted = visible
            .clone()
            .chain(ahead.clone().filter(|i| !visible.contains(i)));
        for i in wanted {
            let (wpt, hpt) = self.page_pts[i];
            let page_scale = scale.min(MAX_BITMAP_SIDE / wpt.max(hpt).max(1.0));
            let fresh = self.page_scale[i].is_some_and(|s| (s - page_scale).abs() < 1e-3);
            if !fresh {
                jobs.push(Job {
                    page: i,
                    scale: page_scale,
                    kind: Kind::Page,
                });
            }
        }
        self.renderer.set_page_jobs(jobs);
        let keep = ahead.start.saturating_sub(KEEP_PAGES)..(ahead.end + KEEP_PAGES).min(count);
        for i in (0..count).filter(|i| !keep.contains(i)) {
            if self.page_scale[i].take().is_some() {
                let mut row = self.pages.row_data(i).unwrap();
                row.image = Image::default();
                self.pages.set_row_data(i, row);
            }
        }
        self.current = self.layout.current(top, height);
        w.set_current_page(self.current as i32 + 1);
    }

    fn go_to_page(&mut self, page: usize) {
        if self.page_count() == 0 {
            return;
        }
        let page = page.min(self.page_count() - 1);
        let top = self.clamp_scroll(self.layout.top_of(page));
        self.window().set_scroll_y(-top);
        self.refresh_view();
        // A short last page cannot scroll to the top; show it as current.
        self.current = page;
        self.window().set_current_page(page as i32 + 1);
    }

    fn apply_rendered(&mut self, r: crate::render::Rendered) {
        if r.generation != self.generation || r.job.page >= self.page_count() {
            return;
        }
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(r.width, r.height);
        buf.make_mut_bytes().copy_from_slice(&r.rgba);
        let image = Image::from_rgba8(buf);
        match r.job.kind {
            Kind::Page => {
                self.page_scale[r.job.page] = Some(r.job.scale);
                let mut row = self.pages.row_data(r.job.page).unwrap();
                row.image = image;
                self.pages.set_row_data(r.job.page, row);
            }
            Kind::Thumb => {
                let mut row = self.thumbs.row_data(r.job.page).unwrap();
                row.image = image;
                self.thumbs.set_row_data(r.job.page, row);
            }
        }
    }

    fn set_selection(&mut self, selection: BTreeSet<usize>) {
        for i in self.selection.symmetric_difference(&selection) {
            if let Some(mut row) = self.thumbs.row_data(*i) {
                row.selected = selection.contains(i);
                self.thumbs.set_row_data(*i, row);
            }
        }
        self.selection = selection;
        self.selection_changed();
    }

    /// Tell the window how many pages are selected (for Rotate).
    fn selection_changed(&self) {
        let w = self.window();
        w.set_selected_pages(self.selection.len() as i32);
        w.set_last_selected_page(self.selection.last().map_or(0, |p| p + 1) as i32);
    }

    /// Where Import puts pages: after the last selected page, else the end.
    fn import_position(&self) -> usize {
        self.selection.last().map_or(self.page_count(), |&p| p + 1)
    }

    /// Turn the selected pages a quarter turn clockwise (`turns` 1) or
    /// counter-clockwise (-1). The selection stays, so they can turn again.
    fn rotate_selected(&mut self, turns: i32) {
        let pages: Vec<usize> = self.selection.iter().copied().collect();
        let Some(doc) = self.doc.clone() else { return };
        if pages.is_empty() {
            return;
        }
        if let Err(e) = doc.lock().unwrap().rotate_pages(&pages, turns) {
            return self.show_message("Could not rotate", &e.to_string());
        }
        self.dirty = true;
        self.snapshot();
        self.tools.object = None;
        self.tools.region = None;
        self.tools.selection_rects.clear();
        self.tools.selection_text.clear();
        self.tools.chars.clear();
        self.reload_pages();
        self.sync_tool_flags();
        self.rebuild_marks();
        self.update_title();
        self.refresh_view();
        let n = pages.len();
        self.set_status(&format!(
            "Rotated {n} page{} {}. Save to keep it.",
            if n == 1 { "" } else { "s" },
            if turns > 0 {
                "clockwise"
            } else {
                "counter-clockwise"
            }
        ));
    }

    fn thumb_clicked(&mut self, i: usize, toggle: bool, extend: bool) {
        if i >= self.page_count() {
            return;
        }
        if extend {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            self.set_selection((a..=b).collect());
        } else if toggle {
            let mut s = self.selection.clone();
            if !s.remove(&i) {
                s.insert(i);
            }
            self.anchor = i;
            self.set_selection(s);
        } else {
            self.anchor = i;
            self.set_selection(BTreeSet::from([i]));
            self.go_to_page(i);
        }
    }

    /// The default page range for a page tool: the selected pages, else
    /// `fallback`.
    fn default_range(&self, fallback: String) -> String {
        if self.selection.is_empty() {
            fallback
        } else {
            pages::format_page_ranges(&self.selection.iter().copied().collect::<Vec<_>>())
        }
    }

    fn run_task(
        &self,
        status: &str,
        task: impl FnOnce(&Document) -> anyhow::Result<String> + Send + 'static,
    ) {
        let Some(doc) = self.doc.clone() else { return };
        self.set_status(status);
        let tx = self.tasks_tx.clone();
        std::thread::spawn(move || {
            let result = task(&doc.lock().unwrap());
            let _ = tx.send(match result {
                Ok(m) => TaskMsg::Done(m),
                Err(e) => TaskMsg::Failed(format!("{e:#}")),
            });
        });
    }

    fn remove_pages(&mut self, list: &[usize]) -> pumapdf_core::Result<()> {
        let Some(doc) = self.doc.clone() else {
            return Ok(());
        };
        doc.lock().unwrap().remove_pages(list)?;
        self.dirty = true;
        let first = list.iter().copied().min().unwrap_or(0);
        self.selection.clear();
        self.selection_changed();
        // Redaction marks stay on the pages that are left.
        let removed: BTreeSet<usize> = list.iter().copied().collect();
        let marks: Vec<_> = self
            .tools
            .redact_marks
            .iter()
            .filter(|(p, _)| !removed.contains(p))
            .map(|(p, r)| (p - removed.range(..*p).count(), *r))
            .collect();
        let texts = std::mem::take(&mut self.tools.redact_texts);
        self.tools_reset();
        self.tools.redact_marks = marks;
        self.tools.redact_texts = texts;
        self.snapshot();
        self.sync_tool_flags();
        self.reload_pages();
        self.go_to_page(first.min(self.page_count().saturating_sub(1)));
        self.set_status(&format!(
            "Removed {} page{}",
            list.len(),
            if list.len() == 1 { "" } else { "s" }
        ));
        Ok(())
    }

    /// Put the pages in `order` (a permutation, zero-based) as one undo step.
    fn reorder_pages(&mut self, order: &[usize]) -> pumapdf_core::Result<()> {
        let Some(doc) = self.doc.clone() else {
            return Ok(());
        };
        {
            let mut d = doc.lock().unwrap();
            let new = d.reordered(order)?;
            *d = new;
        }
        self.dirty = true;
        self.selection.clear();
        self.selection_changed();
        // Marks and typed redaction texts are tied to page positions.
        self.tools_reset();
        self.snapshot();
        self.sync_tool_flags();
        self.reload_pages();
        self.go_to_page(0);
        self.set_status("Reordered pages. Save to keep the change.");
        Ok(())
    }

    fn save_to(&mut self, path: PathBuf) -> bool {
        let Some(doc) = self.doc.clone() else {
            return false;
        };
        if self.page_count() == 0 {
            self.show_message(
                "Nothing to save yet",
                "The document has no pages. Drag PDFs or images onto the thumbnail column to add some.",
            );
            return false;
        }
        let result = match &self.password {
            None => doc.lock().unwrap().save(&path),
            // Write the protected file again with its password.
            Some(pw) => (|| -> anyhow::Result<()> {
                let bytes = doc.lock().unwrap().to_bytes()?;
                let locked = pumapdf_redact::protect::encrypt(&bytes, pw, "")?;
                let tmp = path.with_extension("pdf.pumapdf-tmp");
                std::fs::write(&tmp, locked)?;
                std::fs::rename(&tmp, &path)?;
                Ok(())
            })()
            .map_err(|e| pumapdf_core::Error::Io(std::io::Error::other(format!("{e:#}")))),
        };
        match result {
            Ok(()) => {
                self.remember_dir(&path);
                self.path = Some(path);
                self.dirty = false;
                self.saved_at = Some(self.hpos);
                self.update_title();
                self.set_status(&format!("Saved {}", self.file_name()));
                true
            }
            Err(e) => {
                self.show_message("Could not save", &e.to_string());
                false
            }
        }
    }
}

/// Pages > Import: choose PDFs and images, inserted in the order chosen
/// after the selected pages (or at the end) as one undo step.
fn import_with_dialog(c: &Shared) {
    let (start, at, title) = {
        let ctl = c.borrow();
        if ctl.doc.is_none() {
            return;
        }
        let at = ctl.import_position();
        let title = if ctl.selection.is_empty() {
            "Import at the end".to_string()
        } else {
            format!("Import after page {at}")
        };
        (ctl.start_dir(), at, title)
    };
    let mut images: Vec<&str> = pumapdf_redact::images::EXTENSIONS.to_vec();
    if !cfg!(target_os = "macos") {
        images.retain(|e| *e != "heic" && *e != "heif");
    }
    let mut all = vec!["pdf", "PDF"];
    all.extend(images.iter().copied());
    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title(title)
        .add_filter("PDF and images", &all)
        .add_filter("PDF", &["pdf", "PDF"])
        .add_filter("Images", &images);
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    let c = c.clone();
    let _ = slint::spawn_local(async move {
        let Some(files) = dialog.pick_files().await else {
            return;
        };
        let paths: Vec<PathBuf> = files.iter().map(|f| f.path().to_path_buf()).collect();
        let mut ctl = c.borrow_mut();
        if let Some(first) = paths.first() {
            ctl.remember_dir(first);
        }
        ctl.insert_files(at, &paths);
    });
}

/// Pages > Merge PDFs: choose PDFs (in the order chosen), then where to save
/// the combined file. The open document is not changed.
fn merge_with_dialog(c: &Shared) {
    let start = c.borrow().start_dir();
    let c = c.clone();
    let _ = slint::spawn_local(async move {
        let Some(files) = pdf_dialog(start.clone())
            .set_title("Choose the PDFs to merge, in order")
            .pick_files()
            .await
        else {
            return;
        };
        let files: Vec<PathBuf> = files.iter().map(|f| f.path().to_path_buf()).collect();
        if files.len() < 2 {
            c.borrow().show_message(
                "Merge PDFs",
                "Choose two or more PDFs. To add pages to the open document, use Import.",
            );
            return;
        }
        let Some(out) = pdf_dialog(start)
            .set_file_name("merged.pdf")
            .save_file()
            .await
        else {
            return;
        };
        let out = out.path().to_path_buf();
        let result = files
            .iter()
            .map(Document::open)
            .collect::<pumapdf_core::Result<Vec<_>>>()
            .and_then(|docs| {
                let refs: Vec<&Document> = docs.iter().collect();
                let merged = Document::merge(&refs)?;
                merged.save(&out)?;
                Ok(merged.page_count())
            });
        let ctl = c.borrow();
        match result {
            Ok(n) => ctl.set_status(&format!(
                "Merged {} files ({n} pages) into {}",
                files.len(),
                out.display()
            )),
            Err(e) => ctl.show_message("Could not merge the PDFs", &e.to_string()),
        }
    });
}

fn pdf_dialog(start: Option<PathBuf>) -> rfd::AsyncFileDialog {
    let d = rfd::AsyncFileDialog::new().add_filter("PDF", &["pdf", "PDF"]);
    match start {
        Some(dir) => d.set_directory(dir),
        None => d,
    }
}

// ---- Actions that may show a native dialog -------------------------------
// Dialogs are asynchronous: a blocking native dialog run from inside a Slint
// callback starts a nested event loop and winit aborts the process on macOS.
// So each action spawns a task on the Slint event loop and continues when the
// user answers, and never holds the controller borrowed while a dialog is open.

/// Choose PDFs to open. The first goes into this window when it is empty;
/// the others (or all, when it shows a document) each get a new window.
fn open_with_dialog(c: &Shared) {
    let start = c.borrow().start_dir();
    let c = c.clone();
    let _ = slint::spawn_local(async move {
        let Some(files) = pdf_dialog(start).pick_files().await else {
            return;
        };
        for file in files {
            open_somewhere(&c, file.path().to_path_buf());
        }
    });
}

pub fn open_path(c: &Shared, path: PathBuf) {
    if ask_unsaved(c, After::OpenPath(path.clone())) {
        return;
    }
    let mut ctl = c.borrow_mut();
    match Document::open(&path) {
        Ok(doc) => {
            ctl.remember_dir(&path);
            ctl.load(Some(doc), Some(path));
            let n = ctl.page_count();
            ctl.set_status(&format!("{n} page{}", if n == 1 { "" } else { "s" }));
            if ctl.settings.register_use(NAG_EVERY) {
                ctl.window().set_show_splash(true);
            }
            ctl.share_settings();
        }
        Err(e) if is_password_error(&e) => {
            let w = ctl.window();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            ctl.password_path = Some(path);
            w.set_password_file(name.into());
            w.set_password_text(SharedString::new());
            w.set_password_error(SharedString::new());
            w.set_show_password(true);
        }
        Err(e) => {
            ctl.show_message(
                &format!("Could not open {}", path.display()),
                &e.to_string(),
            );
        }
    }
}

fn is_password_error(e: &pumapdf_core::Error) -> bool {
    matches!(e, pumapdf_core::Error::Pdf(p) if format!("{p:?}").contains("Password"))
}

/// Open the file waiting in the password dialog with the typed password.
fn password_ok(c: &Shared) {
    let mut ctl = c.borrow_mut();
    let w = ctl.window();
    let Some(path) = ctl.password_path.clone() else {
        return;
    };
    let pw = w.get_password_text().to_string();
    let opened = std::fs::read(&path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            // Edit a decrypted copy; saving encrypts it again (see save_to).
            pumapdf_redact::protect::decrypt(&bytes, &pw).map_err(|e| match e {
                pumapdf_redact::Error::WrongPassword => "The password is not correct.".to_string(),
                e => e.to_string(),
            })
        })
        .and_then(|plain| Document::from_bytes(plain, None).map_err(|e| e.to_string()));
    match opened {
        Ok(doc) => {
            w.set_show_password(false);
            w.set_password_text(SharedString::new());
            ctl.password_path = None;
            ctl.remember_dir(&path);
            ctl.load(Some(doc), Some(path));
            ctl.password = Some(pw);
            let n = ctl.page_count();
            ctl.set_status(&format!(
                "{n} page{}. Protected: saving keeps the password.",
                if n == 1 { "" } else { "s" }
            ));
        }
        Err(e) => w.set_password_error(e.into()),
    }
}

/// If the document has unsaved changes, ask about them and do `after` once
/// the user answers. Returns true when the question was shown.
fn ask_unsaved(c: &Shared, after: After) -> bool {
    let mut ctl = c.borrow_mut();
    if !ctl.dirty || ctl.doc.is_none() {
        return false;
    }
    ctl.after_unsaved = Some(after);
    ctl.window().set_show_unsaved(true);
    true
}

fn continue_after(c: &Shared, after: After) {
    match after {
        After::OpenPath(p) => open_path(c, p),
        After::Close => c.borrow_mut().load(None, None),
        After::CloseWindow => close_window(c),
        After::Quit => quit_all(),
    }
}

/// Save to the document's own path, or ask for one. When the save succeeds,
/// do `after` (the action that was waiting on unsaved changes).
fn save(c: &Shared, after: Option<After>) {
    let path = c.borrow().path.clone();
    match path {
        Some(p) => save_to_path(c, p, after),
        None => save_as(c, after),
    }
}

/// Save to `path`. With redaction marks, warn first: saving applies them.
fn save_to_path(c: &Shared, path: PathBuf, after: Option<After>) {
    {
        let mut ctl = c.borrow_mut();
        if !ctl.tools.redact_marks.is_empty() {
            ctl.redact_save = Some((path, after));
            ctl.window().set_show_redact_dialog(true);
            return;
        }
    }
    let ok = c.borrow_mut().save_to(path);
    finish_save(c, ok, after);
}

fn finish_save(c: &Shared, ok: bool, after: Option<After>) {
    if let (true, Some(after)) = (ok, after) {
        continue_after(c, after);
    }
}

fn save_as(c: &Shared, after: Option<After>) {
    let (start, name) = {
        let ctl = c.borrow();
        if ctl.doc.is_none() {
            return;
        }
        (ctl.start_dir(), ctl.file_name())
    };
    let c = c.clone();
    let _ = slint::spawn_local(async move {
        if let Some(file) = pdf_dialog(start).set_file_name(name).save_file().await {
            save_to_path(&c, file.path().to_path_buf(), after);
        }
    });
}

fn show_range_dialog(c: &Shared, op: RangeOp) {
    let ctl = c.borrow();
    if ctl.doc.is_none() {
        return;
    }
    let w = ctl.window();
    let current = (ctl.current + 1).to_string();
    let pages = match op {
        RangeOp::ExportImages => ctl.default_range(format!("1-{}", ctl.page_count())),
        // Selected pages move to the front, the others follow.
        RangeOp::Reorder if ctl.selection.is_empty() => "reverse".to_string(),
        RangeOp::Reorder => format!("{},rest", ctl.default_range(String::new())),
        _ => ctl.default_range(current),
    };
    w.set_range_pages(pages.into());
    w.set_range_extra(ctl.settings.png_dpi.to_string().into());
    let formats = pumapdf_core::ExportFormat::available();
    let names: Vec<SharedString> = formats.iter().map(|f| f.name().into()).collect();
    w.set_range_choices(slint::ModelRc::new(VecModel::from(names)));
    // The format used last, else PNG.
    let last = pumapdf_core::ExportFormat::from_name(&ctl.settings.export_format)
        .unwrap_or(pumapdf_core::ExportFormat::Png);
    w.set_range_choice(formats.iter().position(|&g| g == last).unwrap_or(0) as i32);
    w.set_range_error(SharedString::new());
    w.set_range_op(op);
}

fn range_ok(c: &Shared) {
    let w = c.borrow().window();
    let op = w.get_range_op();
    let count = c.borrow().page_count();
    if op == RangeOp::Reorder {
        let order = match pumapdf_core::merge::parse_order(&w.get_range_pages(), count) {
            Ok(o) => o,
            Err(e) => return w.set_range_error(e.to_string().into()),
        };
        w.set_range_op(RangeOp::None);
        if let Err(e) = c.borrow_mut().reorder_pages(&order) {
            c.borrow()
                .show_message("Could not reorder pages", &e.to_string());
        }
        return;
    }
    let list = match pages::parse_page_ranges(&w.get_range_pages(), count) {
        Ok(l) => l,
        Err(e) => return w.set_range_error(e.to_string().into()),
    };
    match op {
        RangeOp::ExportImages => {
            let dpi: u32 = match w.get_range_extra().trim().parse() {
                Ok(d) if (18..=1200).contains(&d) => d,
                _ => {
                    return w.set_range_error(
                        "The resolution must be a whole number from 18 to 1200.".into(),
                    )
                }
            };
            let formats = pumapdf_core::ExportFormat::available();
            let format = formats
                .get(w.get_range_choice().max(0) as usize)
                .copied()
                .unwrap_or(pumapdf_core::ExportFormat::Png);
            w.set_range_op(RangeOp::None);
            let start = {
                let mut ctl = c.borrow_mut();
                ctl.settings.png_dpi = dpi;
                ctl.settings.export_format = format.name().into();
                ctl.share_settings();
                ctl.path
                    .as_ref()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
            };
            let mut dialog = rfd::AsyncFileDialog::new()
                .set_title(format!("Export {} files to folder", format.name()));
            if let Some(dir) = start {
                dialog = dialog.set_directory(dir);
            }
            let c = c.clone();
            let _ = slint::spawn_local(async move {
                let Some(dir) = dialog.pick_folder().await else {
                    return;
                };
                let dir = dir.path().to_path_buf();
                let ctl = c.borrow();
                let stem = ctl.stem();
                ctl.run_task(
                    &format!("Exporting {} files…", format.name()),
                    move |doc| {
                        let files = doc.export_images(&list, dpi as f32, &dir, &stem, format)?;
                        Ok(format!(
                            "Exported {} {} file{} to {}",
                            files.len(),
                            format.name(),
                            plural(files.len()),
                            dir.display()
                        ))
                    },
                );
            });
        }
        RangeOp::Remove => {
            let unique: BTreeSet<_> = list.iter().collect();
            if unique.len() >= count {
                return w.set_range_error(
                    "A PDF needs at least one page, so not every page can be removed.".into(),
                );
            }
            w.set_range_op(RangeOp::None);
            if let Err(e) = c.borrow_mut().remove_pages(&list) {
                c.borrow()
                    .show_message("Could not remove pages", &e.to_string());
            }
        }
        RangeOp::Extract => {
            w.set_range_op(RangeOp::None);
            let (start, name) = {
                let ctl = c.borrow();
                (
                    ctl.start_dir(),
                    format!(
                        "{} pages {}.pdf",
                        ctl.stem(),
                        pages::format_page_ranges(&list)
                    ),
                )
            };
            let c = c.clone();
            let _ = slint::spawn_local(async move {
                let Some(file) = pdf_dialog(start).set_file_name(name).save_file().await else {
                    return;
                };
                let path = file.path().to_path_buf();
                c.borrow().run_task("Extracting pages…", move |doc| {
                    doc.extract_pages(&list)?.save(&path)?;
                    Ok(format!(
                        "Saved {} page{} to {}",
                        list.len(),
                        plural(list.len()),
                        path.display()
                    ))
                });
            });
        }
        RangeOp::None | RangeOp::Reorder => {}
    }
}

fn split_ok(c: &Shared) {
    let w = c.borrow().window();
    let count = c.borrow().page_count();
    let groups = if w.get_split_mode() == 0 {
        match w.get_split_every().trim().parse::<usize>() {
            Ok(n) if n >= 1 => pages::split_every(count, n),
            _ => return w.set_split_error("Enter how many pages go in each file.".into()),
        }
    } else {
        let parsed: Result<Vec<_>, _> = w
            .get_split_ranges()
            .split(';')
            .filter(|s| !s.trim().is_empty())
            .map(|s| pages::parse_page_ranges(s, count))
            .collect();
        match parsed {
            Ok(g) if !g.is_empty() => g,
            Ok(_) => return w.set_split_error("Enter at least one range.".into()),
            Err(e) => return w.set_split_error(e.to_string().into()),
        }
    };
    w.set_split_open(false);
    let start = c
        .borrow()
        .path
        .as_ref()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let mut dialog = rfd::AsyncFileDialog::new().set_title("Save the parts to folder");
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    let c = c.clone();
    let _ = slint::spawn_local(async move {
        let Some(dir) = dialog.pick_folder().await else {
            return;
        };
        let dir = dir.path().to_path_buf();
        let ctl = c.borrow();
        let stem = ctl.stem();
        ctl.run_task("Splitting…", move |doc| {
            let files = doc.split(&groups, &dir, &stem)?;
            Ok(format!(
                "Wrote {} file{} to {}",
                files.len(),
                plural(files.len()),
                dir.display()
            ))
        });
    });
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Runs on a timer: hands rendered pages and task results to the UI.
/// Runs on a timer for all windows.
fn tick_all() {
    #[cfg(target_os = "macos")]
    {
        crate::macos_menu::enforce_app_menu();
        // Cmd+Q: ask about unsaved documents first.
        if crate::macos_menu::take_quit_requested() {
            quit_all();
        }
        let about = crate::macos_menu::take_about_requested();
        let settings = crate::macos_menu::take_settings_requested();
        if about || settings {
            if let Some(c) = active() {
                if let Ok(ctl) = c.try_borrow() {
                    if about {
                        ctl.window().set_show_about(true);
                    }
                    if settings {
                        open_settings(&ctl);
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    open_requested_files();
    for c in windows() {
        tick(&c);
    }
}

/// PDFs the system asked a running app to open (Dock or Finder icon, Open
/// With): each goes in the active window when it is empty, else a new one.
#[cfg(target_os = "macos")]
fn open_requested_files() {
    let files = crate::open_macos::take_opened();
    if files.is_empty() {
        return;
    }
    // A native dialog may have the window borrowed; try again next tick.
    let Some(c) = active().filter(|c| c.try_borrow_mut().is_ok()) else {
        return crate::open_macos::put_back(files);
    };
    for p in files {
        open_somewhere(&c, p);
    }
}

fn tick(c: &Shared) {
    // A native dialog may be open with the controller borrowed.
    let Ok(mut ctl) = c.try_borrow_mut() else {
        return;
    };
    ctl.drop_tick();
    let mut n = 0;
    while let Some(r) = ctl.renderer.try_recv() {
        ctl.apply_rendered(r);
        n += 1;
        if n >= 16 {
            break; // keep the UI responsive; the rest comes next tick
        }
    }
    while let Ok(msg) = ctl.tasks_rx.try_recv() {
        match msg {
            TaskMsg::Done(m) => ctl.set_status(&m),
            TaskMsg::Failed(m) => {
                ctl.after_redact = None;
                ctl.set_status("");
                ctl.show_message("The operation failed", &m);
            }
            TaskMsg::Redacted(path, bytes) => {
                if ctl.redacted(path, bytes) {
                    if let Some(after) = ctl.after_redact.take() {
                        drop(ctl);
                        continue_after(c, after);
                        return;
                    }
                }
                ctl.after_redact = None;
            }
            TaskMsg::Ocred {
                pages,
                skipped,
                words,
                error,
            } => ctl.ocr_done(pages, skipped, words, error),
            TaskMsg::Result(title, text) => {
                ctl.set_status("");
                let w = ctl.window();
                w.set_result_title(title.into());
                w.set_result_text(text.into());
                w.set_show_result(true);
            }
        }
    }
}

fn open_settings(ctl: &Ctl) {
    let w = ctl.window();
    w.set_settings_theme_index(if ctl.settings.theme_is_dark() { 1 } else { 0 });
    w.set_settings_font_index(ctl.settings.font_size_index());
    ctl.show_ai_settings();
    w.set_show_settings(true);
}

fn apply_appearance(w: &MainWindow, settings: &Settings) {
    w.set_theme_dark(settings.theme_is_dark());
    apply_highlight(w, &settings.highlight, settings.theme_is_dark());
    let px = settings.font_size_px(kit::sys_colors::system_font_size());
    w.set_base_font_size(px);
}

/// Use the user's Highlight color for the theme, or the OS one when blank.
fn apply_highlight(w: &MainWindow, h: &kit::highlight::UserHighlight, dark: bool) {
    let theme = w.global::<Theme>();
    let col = |[r, g, b]: kit::highlight::Rgb| slint::Color::from_rgb_u8(r, g, b);
    match h.color(dark) {
        Some(rgb) => {
            theme.set_user_highlight(col(rgb).into());
            theme.set_user_highlight_text(col(kit::highlight::contrast_color(rgb)).into());
            theme.set_has_user_highlight(true);
        }
        None => theme.set_has_user_highlight(false),
    }
    w.set_hl_hex(h.hex(dark).into());
    w.set_hl_color(col(h.color(dark).unwrap_or([128, 128, 128])));
}

/// Push the OS selection and accent colors into the kit's Theme.
fn apply_system_colors(w: &MainWindow) {
    if let Some(c) = kit::sys_colors::system_colors() {
        let theme = w.global::<Theme>();
        let col = |c: kit::sys_colors::Rgb| {
            slint::Brush::SolidColor(slint::Color::from_rgb_u8(c.r, c.g, c.b))
        };
        theme.set_sys_highlight(col(c.highlight));
        theme.set_sys_highlight_text(col(c.highlight_text));
        theme.set_sys_accent(col(c.accent));
        theme.set_has_sys_colors(true);
    }
}

fn app_icon() -> Option<Image> {
    let img = image::load_from_memory(include_bytes!("resources/app_icon_256.png")).ok()?;
    let rgba = img.into_rgba8();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    );
    Some(Image::from_rgba8(buf))
}

/// Build the window and its controller.
pub fn build(settings: Settings) -> Result<(MainWindow, Shared), slint::PlatformError> {
    let w = MainWindow::new()?;
    w.set_app_version(env!("CARGO_PKG_VERSION").into());
    w.set_is_macos(cfg!(target_os = "macos"));
    if let Some(icon) = app_icon() {
        w.set_app_icon(icon);
    }
    apply_system_colors(&w);
    let presets: Vec<Swatch> = kit::highlight::PRESETS
        .iter()
        .map(|h| {
            let [r, g, b] = kit::highlight::parse_hex(h).unwrap_or([128, 128, 128]);
            Swatch {
                color: slint::Color::from_rgb_u8(r, g, b),
                hex: (*h).into(),
            }
        })
        .collect();
    w.set_hl_presets(slint::ModelRc::new(VecModel::from(presets)));
    apply_appearance(&w, &settings);
    w.set_licensed(settings.is_licensed());
    w.set_settings_theme_index(if settings.theme_is_dark() { 1 } else { 0 });
    w.set_settings_font_index(settings.font_size_index());

    let pages = Rc::new(VecModel::<PageItem>::default());
    let thumbs = Rc::new(VecModel::<ThumbItem>::default());
    w.set_pages(pages.clone().into());
    w.set_thumbs(thumbs.clone().into());
    let (tasks_tx, tasks_rx) = channel();
    let c: Shared = Rc::new(RefCell::new(Ctl {
        w: w.as_weak(),
        settings,
        doc: None,
        path: None,
        dirty: false,
        page_pts: Vec::new(),
        layout: Layout::default(),
        zoom: 1.0,
        fit_width: true,
        generation: 0,
        page_scale: Vec::new(),
        pages,
        thumbs,
        selection: BTreeSet::new(),
        anchor: 0,
        current: 0,
        renderer: Renderer::new(),
        tasks_tx,
        tasks_rx,
        after_unsaved: None,
        tools: tools::ToolState::default(),
        transforms: Vec::new(),
        password: None,
        password_path: None,
        hl_pending: None,
        history: Vec::new(),
        hpos: 0,
        saved_at: None,
        hold_history: false,
        redact_save: None,
        after_redact: None,
        drops: dropping::DropState::default(),
        model_lookup: kit::ai::ModelLookup::new(),
    }));
    dropping::watch(&w, c.borrow().drops.queue.clone());
    w.set_marks(c.borrow().tools.marks.clone().into());
    w.set_can_paste_object(tools::has_object_clip());
    w.set_window_names(WINDOW_NAMES.with(|m| m.clone()).into());
    c.borrow().show_ai_settings();
    c.borrow().sync_tool_flags();
    c.borrow().update_title();
    wire(&w, &c);
    Ok((w, c))
}

fn wire(w: &MainWindow, c: &Shared) {
    macro_rules! on {
        ($setter:ident, |$ctl:ident $(, $arg:ident)*| $body:expr) => {{
            let c = c.clone();
            w.$setter(move |$($arg),*| {
                let $ctl = &c;
                set_active($ctl);
                $body
            });
        }};
    }
    on!(on_open_file, |c| open_with_dialog(c));
    on!(on_save, |c| save(c, None));
    on!(on_save_as, |c| save_as(c, None));
    // Close shuts the window, unless it is the only one: then it closes the
    // document and keeps the window.
    on!(on_close_doc, |c| {
        let last = windows().len() <= 1;
        let after = || {
            if last {
                After::Close
            } else {
                After::CloseWindow
            }
        };
        if !ask_unsaved(c, after()) {
            continue_after(c, after());
        }
    });
    on!(on_open_settings, |c| open_settings(&c.borrow()));
    on!(on_show_ocr, |c| c.borrow().open_ocr());
    on!(on_ocr_ok, |c| c.borrow_mut().ocr_ok());
    on!(on_thumb_drag, |c, y| c.borrow_mut().thumb_drag(y));
    on!(on_thumb_drop, |c| c.borrow_mut().thumb_drop());
    on!(on_sheet_moved, |c, to| {
        let mut ctl = c.borrow_mut();
        let pages: Vec<usize> = ctl.selection.iter().copied().collect();
        ctl.move_pages(&pages, to.max(0) as usize);
    });
    on!(on_import_pages, |c| import_with_dialog(c));
    on!(on_rotate_pages, |c, turns| c
        .borrow_mut()
        .rotate_selected(turns));
    on!(on_window_command, |c, command| window_command(c, command));
    on!(on_window_chosen, |_c, i| choose_window(i.max(0) as usize));
    // File > New: an empty document here, or in a new window when this one
    // already shows one.
    on!(on_new_document, |c| {
        if c.borrow().doc.is_none() {
            c.borrow_mut().new_document();
        } else if let Some(n) = new_window() {
            n.borrow_mut().new_document();
        }
    });
    on!(on_new_window, |_c| {
        new_window();
    });
    on!(on_quit, |_c| quit_all());
    on!(on_zoom_in, |c| {
        let z = layout::zoom_in(c.borrow().zoom);
        c.borrow_mut().set_zoom(z, false);
    });
    on!(on_zoom_out, |c| {
        let z = layout::zoom_out(c.borrow().zoom);
        c.borrow_mut().set_zoom(z, false);
    });
    on!(on_zoom_actual, |c| c.borrow_mut().set_zoom(1.0, false));
    on!(on_zoom_fit, |c| {
        let mut ctl = c.borrow_mut();
        let z = layout::fit_width_zoom(&ctl.page_pts, ctl.window().get_view_width());
        ctl.set_zoom(z, true);
    });
    on!(on_go_to_page, |c, page| c
        .borrow_mut()
        .go_to_page((page.max(1) - 1) as usize));
    on!(on_view_changed, |c| {
        if let Ok(mut ctl) = c.try_borrow_mut() {
            ctl.refresh_view();
        }
    });
    on!(on_thumb_clicked, |c, i, toggle, extend| c
        .borrow_mut()
        .thumb_clicked(i.max(0) as usize, toggle, extend));
    on!(on_show_range_dialog, |c, op| show_range_dialog(c, op));
    on!(on_range_ok, |c| range_ok(c));
    on!(on_show_split, |c| {
        let ctl = c.borrow();
        let w = ctl.window();
        w.set_split_error(SharedString::new());
        if w.get_split_ranges().is_empty() {
            w.set_split_ranges(format!("1-{}", ctl.page_count()).into());
        }
        w.set_split_open(true);
    });
    on!(on_split_ok, |c| split_ok(c));
    on!(on_show_merge, |c| merge_with_dialog(c));
    on!(on_unsaved_save, |c| {
        c.borrow().window().set_show_unsaved(false);
        let after = c.borrow_mut().after_unsaved.take();
        save(c, after);
    });
    on!(on_unsaved_discard, |c| {
        c.borrow().window().set_show_unsaved(false);
        let after = {
            let mut ctl = c.borrow_mut();
            ctl.dirty = false;
            ctl.after_unsaved.take()
        };
        if let Some(after) = after {
            continue_after(c, after);
        }
    });
    on!(on_unsaved_cancel, |c| {
        let mut ctl = c.borrow_mut();
        ctl.after_unsaved = None;
        ctl.window().set_show_unsaved(false);
    });
    on!(on_open_url, |_c, url| {
        if let Err(e) = kit::browser::open(url.as_str()) {
            eprintln!("could not open {url}: {e}");
        }
    });
    on!(on_license_key_edited, |c| {
        let w = c.borrow().window();
        let formatted = kit::license::format_key(&w.get_license_key());
        if formatted != w.get_license_key().as_str() {
            w.set_license_key(formatted.clone().into());
        }
        w.set_license_valid(license_mgr::is_valid(&formatted, &w.get_license_email()));
    });
    on!(on_license_save, |c| {
        let mut ctl = c.borrow_mut();
        let w = ctl.window();
        ctl.settings.license_email = w.get_license_email().trim().to_string();
        ctl.settings.license_key = kit::license::normalize_key(&w.get_license_key());
        let _ = ctl.settings.save();
        w.set_licensed(ctl.settings.is_licensed());
        ctl.share_settings();
        w.set_show_license(false);
    });
    on!(on_settings_save, |c| {
        let mut ctl = c.borrow_mut();
        let w = ctl.window();
        ctl.settings.theme = if w.get_settings_theme_index() == 1 {
            "Dark"
        } else {
            "Light"
        }
        .into();
        ctl.settings.font_size = Settings::font_size_from_index(w.get_settings_font_index());
        ctl.read_ai_settings();
        if let Some(h) = ctl.hl_pending.take() {
            ctl.settings.highlight = h;
        }
        let _ = ctl.settings.save();
        apply_appearance(&w, &ctl.settings);
        ctl.share_settings();
        w.set_show_settings(false);
    });
    on!(on_settings_cancel, |c| {
        c.borrow_mut().hl_pending = None;
        let ctl = c.borrow();
        let w = ctl.window();
        apply_appearance(&w, &ctl.settings);
        w.set_settings_theme_index(if ctl.settings.theme_is_dark() { 1 } else { 0 });
        w.set_settings_font_index(ctl.settings.font_size_index());
        ctl.show_ai_settings();
        w.set_show_settings(false);
    });
    on!(on_hl_edited, |c, text| {
        let mut ctl = c.borrow_mut();
        let w = ctl.window();
        let dark = w.get_theme_dark();
        let mut h = ctl
            .hl_pending
            .clone()
            .unwrap_or_else(|| ctl.settings.highlight.clone());
        if h.set(dark, text.as_str()) {
            apply_highlight(&w, &h, dark);
            ctl.hl_pending = Some(h);
        }
    });
    // The Theme menu in Settings changed: show that theme's Highlight.
    on!(on_hl_refresh, |c| {
        let ctl = c.borrow();
        let w = ctl.window();
        let h = ctl.hl_pending.as_ref().unwrap_or(&ctl.settings.highlight);
        apply_highlight(&w, h, w.get_theme_dark());
    });
    on!(on_font_size_changed, |c, index| {
        let ctl = c.borrow();
        let mut preview = ctl.settings.clone();
        preview.font_size = Settings::font_size_from_index(index);
        let px = preview.font_size_px(kit::sys_colors::system_font_size());
        ctl.window().set_base_font_size(px);
    });

    wire_tools(w, c);

    let close_c = c.clone();
    w.window().on_close_requested(move || {
        if !ask_unsaved(&close_c, After::CloseWindow) {
            close_window(&close_c);
        }
        slint::CloseRequestResponse::KeepWindowShown
    });
}

/// Callbacks of the page tools (see tools.rs).
fn wire_tools(w: &MainWindow, c: &Shared) {
    macro_rules! on {
        ($setter:ident, |$ctl:ident $(, $arg:ident)*| $body:expr) => {{
            let c = c.clone();
            w.$setter(move |$($arg),*| {
                let $ctl = &c;
                set_active($ctl);
                $body
            });
        }};
    }
    on!(on_edit, |c, op| {
        let ctl = c.borrow();
        let w = ctl.window();
        // In Select Object mode, Cut, Copy and Paste work on added text and
        // signatures.
        if !w.get_dialog_open() && w.get_tool() == Tool::Object {
            let selected = w.get_object_page() >= 0;
            drop(ctl);
            let done = match op {
                1 if selected => {
                    c.borrow_mut().object_cut();
                    true
                }
                2 if selected => c.borrow().object_copy(),
                3 => c.borrow_mut().object_paste(),
                _ => false,
            };
            if !done {
                w.invoke_broadcast_edit(op);
            }
            return;
        }
        if op == 2 && !w.get_dialog_open() && !ctl.tools.selection_text.trim().is_empty() {
            match tools::copy_to_clipboard(&ctl.tools.selection_text) {
                Ok(()) => ctl.set_status("Copied the selected text"),
                Err(e) => ctl.show_message("Could not copy", &e),
            }
        } else {
            w.invoke_broadcast_edit(op);
        }
    });
    on!(on_undo, |c| c.borrow_mut().step_history(-1));
    on!(on_redo, |c| c.borrow_mut().step_history(1));
    on!(on_object_double_click, |c| c.borrow_mut().object_edit());
    on!(on_object_delete, |c| {
        c.borrow_mut().object_delete();
    });
    on!(on_object_press, |c, page, x, y| c
        .borrow_mut()
        .object_press(page.max(0) as usize, x, y));
    on!(on_tool_changed, |c, tool| c.borrow_mut().set_tool(tool));
    on!(on_page_hover, |c, page, x, y| c.borrow_mut().page_hover(
        page.max(0) as usize,
        x,
        y
    ));
    on!(on_field_ok, |c| c.borrow_mut().field_ok());
    on!(on_page_drag_live, |c, page, x0, y0, x1, y1| c
        .borrow_mut()
        .page_drag_live(page.max(0) as usize, x0, y0, x1, y1));
    on!(on_page_drag, |c, page, x0, y0, x1, y1| c
        .borrow_mut()
        .page_drag(page.max(0) as usize, x0, y0, x1, y1));
    on!(on_find, |c, q| c.borrow_mut().find(&q));
    on!(on_find_step, |c, back| c.borrow_mut().find_step(back));
    on!(on_mark_selection, |c| c.borrow_mut().mark_selection());
    on!(on_mark_search_hits, |c| c.borrow_mut().mark_search_hits());
    on!(on_clear_marks, |c| c.borrow_mut().clear_redaction_marks());
    on!(on_redact_ok, |c| {
        let pending = c.borrow_mut().redact_save.take();
        c.borrow().window().set_show_redact_dialog(false);
        if let Some((path, after)) = pending {
            let mut ctl = c.borrow_mut();
            ctl.after_redact = after;
            ctl.apply_redactions(path);
        }
    });
    on!(on_redact_cancel, |c| {
        let mut ctl = c.borrow_mut();
        ctl.redact_save = None;
        ctl.window().set_show_redact_dialog(false);
    });
    on!(on_add_text_ok, |c| c.borrow_mut().add_text_ok());
    on!(on_password_ok, |c| password_ok(c));
    on!(on_show_signatures, |c| {
        let ctl = c.borrow();
        ctl.refresh_signatures();
        let w = ctl.window();
        w.set_signature_error(SharedString::new());
        w.set_show_signatures_dialog(true);
    });
    on!(on_signature_import, |c| {
        let c = c.clone();
        let _ = slint::spawn_local(async move {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Choose a scan or photo of your signature")
                .add_filter("Image", &["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"])
                .pick_file()
                .await;
            if let Some(file) = picked {
                c.borrow_mut().import_signature(file.path());
            }
        });
    });
    on!(on_signature_delete, |c, i| c
        .borrow_mut()
        .delete_signature(i.max(0) as usize));
    on!(on_signature_place, |c, i| c
        .borrow_mut()
        .choose_signature(i.max(0) as usize));
    on!(on_show_form, |c| c.borrow_mut().open_form());
    on!(on_form_text_edited, |c, i, t| c.borrow_mut().form_edit(
        i.max(0) as usize,
        pumapdf_core::forms::FieldValue::Text(t.to_string())
    ));
    on!(on_form_check_toggled, |c, i, on| c.borrow_mut().form_edit(
        i.max(0) as usize,
        pumapdf_core::forms::FieldValue::Checked(on)
    ));
    on!(on_form_choice_picked, |c, i, k| c
        .borrow_mut()
        .form_choice(i.max(0) as usize, k.max(0) as usize));
    on!(on_form_ok, |c| c.borrow_mut().apply_form());
    on!(on_show_markdown, |c| {
        let ctl = c.borrow();
        let w = ctl.window();
        w.set_md_pages(ctl.default_range(format!("1-{}", ctl.page_count())).into());
        w.set_md_error(SharedString::new());
        w.set_show_markdown_dialog(true);
    });
    on!(on_markdown_ok, |c| {
        let w = c.borrow().window();
        let count = c.borrow().page_count();
        let pages = match pages::parse_page_ranges(&w.get_md_pages(), count) {
            Ok(p) => p,
            Err(e) => return w.set_md_error(e.to_string().into()),
        };
        w.set_show_markdown_dialog(false);
        let (start, name) = {
            let ctl = c.borrow();
            (
                ctl.path
                    .as_ref()
                    .and_then(|p| p.parent().map(Path::to_path_buf)),
                format!("{}.textbundle", ctl.stem()),
            )
        };
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title("Save the Markdown TextBundle as")
            .set_file_name(name);
        if let Some(dir) = start {
            dialog = dialog.set_directory(dir);
        }
        let c = c.clone();
        let _ = slint::spawn_local(async move {
            if let Some(file) = dialog.save_file().await {
                let mut path = file.path().to_path_buf();
                if path.extension().map_or(true, |e| e != "textbundle") {
                    path.set_extension("textbundle");
                }
                c.borrow().export_markdown(pages, path);
            }
        });
    });
    on!(on_show_print, |c| c.borrow_mut().open_print());
    on!(on_print_ok, |c| c.borrow_mut().print_ok());
    on!(on_ai_region, |c, what| c.borrow().ai_region(what));
    on!(on_ai_lookup, |c| c.borrow().start_ai_lookup());
    on!(on_ai_service_changed, |c, index| {
        let ctl = c.borrow();
        ctl.fill_in_service_endpoint(index);
        ctl.start_ai_lookup();
    });
    on!(on_result_copy, |c| {
        let ctl = c.borrow();
        let text = ctl.window().get_result_text().to_string();
        if let Err(e) = tools::copy_to_clipboard(&text) {
            ctl.show_message("Could not copy", &e);
        }
    });
}

/// Run the app until the window closes.
pub fn run() -> Result<(), slint::PlatformError> {
    let (w, c) = build(Settings::load())?;
    let licensed = c.borrow().settings.is_licensed();
    w.show()?;
    // PDFs dropped on the Dock icon while the app runs.
    #[cfg(target_os = "macos")]
    crate::open_macos::install();
    WINDOWS.with(|ws| ws.borrow_mut().push((w.clone_strong(), c.clone())));
    set_active(&c);
    refresh_window_menus();

    let tick_timer = slint::Timer::default();
    tick_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(16),
        tick_all,
    );

    // Startup splash for unlicensed users; it closes itself after 20 s.
    let splash_timer = slint::Timer::default();
    if !licensed {
        w.set_show_splash(true);
        let weak = w.as_weak();
        splash_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(20),
            move || {
                if let Some(w) = weak.upgrade() {
                    w.set_show_splash(false);
                }
            },
        );
    }

    // Files named on the command line open once the window has its size,
    // each in its own window.
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if !paths.is_empty() {
        let oc = c.clone();
        slint::Timer::single_shot(Duration::from_millis(50), move || {
            for p in paths {
                open_somewhere(&oc, p);
            }
        });
    }

    drop(w);
    slint::run_event_loop()?;
    if let Some(c) = active() {
        let _ = c.borrow().settings.save();
    }
    WINDOWS.with(|ws| ws.borrow_mut().clear());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_backend_testing::ElementHandle;
    use pumapdf_core::document::testing::{numbered_pdf, page_numbers};

    fn window() -> (MainWindow, Shared) {
        i_slint_backend_testing::init_no_event_loop();
        let (w, c) = build(Settings::default()).unwrap();
        w.window().set_size(slint::LogicalSize::new(1000.0, 800.0));
        w.show().unwrap();
        (w, c)
    }

    #[test]
    fn the_highlight_setting_previews_and_cancel_restores_it() {
        let (w, c) = window();
        let theme = w.global::<Theme>();
        assert!(!theme.get_has_user_highlight());
        w.invoke_hl_edited("#E53935".into());
        assert!(theme.get_has_user_highlight());
        assert_eq!(w.get_hl_hex(), "#E53935");
        assert_eq!(
            theme.get_highlight(),
            slint::Brush::SolidColor(slint::Color::from_rgb_u8(0xE5, 0x39, 0x35))
        );
        assert!(
            w.get_hl_hex() != "" && c.borrow().settings.highlight.is_unset(),
            "not saved yet"
        );
        w.invoke_hl_edited("not a color".into());
        assert_eq!(w.get_hl_hex(), "#E53935", "bad text is ignored");
        w.invoke_settings_cancel();
        assert!(!theme.get_has_user_highlight());
        assert_eq!(w.get_hl_hex(), "");
    }

    fn with_doc(pages: usize) -> (MainWindow, Shared, tempfile::TempDir, PathBuf) {
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.pdf");
        numbered_pdf(pages).save(&path).unwrap();
        open_path(&c, path.clone());
        (w, c, dir, path)
    }

    fn shown(w: &MainWindow, label: &str) -> bool {
        ElementHandle::find_by_accessible_label(w, label)
            .next()
            .is_some()
    }

    /// Wait for the render thread to deliver at least `n` bitmaps.
    fn pump(c: &Shared, n: usize) {
        let mut got = 0;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while got < n && std::time::Instant::now() < deadline {
            let r = c.borrow().renderer.try_recv();
            match r {
                Some(r) => {
                    c.borrow_mut().apply_rendered(r);
                    got += 1;
                }
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(got >= n, "only {got} of {n} bitmaps arrived");
    }

    #[test]
    fn opening_a_pdf_lays_out_its_pages_and_thumbnails() {
        let (w, c, _dir, _) = with_doc(3);
        assert!(w.get_doc_loaded());
        assert_eq!(w.get_doc_title(), "sample.pdf");
        assert_eq!(w.get_page_count(), 3);
        assert_eq!(w.get_current_page(), 1);
        assert_eq!(w.get_pages().row_count(), 3);
        assert_eq!(w.get_thumbs().row_count(), 3);
        assert!(w.get_fit_width(), "documents open at Fit Width");
        assert!(shown(&w, "Page 3"), "a thumbnail per page");
        // The thumbnails can be done before the page is asked for, so wait
        // for the page itself rather than for a number of bitmaps.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while c.borrow().page_scale[0].is_none() && std::time::Instant::now() < deadline {
            pump(&c, 1);
        }
        assert!(
            c.borrow().page_scale[0].is_some(),
            "the first page is rendered"
        );
    }

    #[test]
    fn zoom_buttons_step_and_leave_fit_width() {
        let (w, c, _dir, _) = with_doc(2);
        c.borrow_mut().set_zoom(1.0, false);
        w.invoke_zoom_in();
        assert_eq!(w.get_zoom_percent(), 110);
        assert!(!w.get_fit_width());
        w.invoke_zoom_out();
        w.invoke_zoom_out();
        assert_eq!(w.get_zoom_percent(), 90);
        w.invoke_zoom_actual();
        assert_eq!(w.get_zoom_percent(), 100);
        let h = c.borrow().layout.sizes[0].1;
        assert_eq!(h, (792.0 * layout::PX_PER_PT).round());
    }

    #[test]
    fn going_to_a_page_scrolls_to_it() {
        let (w, c, _dir, _) = with_doc(5);
        c.borrow_mut().set_zoom(0.5, false);
        w.invoke_go_to_page(3);
        assert_eq!(w.get_current_page(), 3);
        let top = c.borrow().layout.top_of(2);
        assert_eq!(-w.get_scroll_y(), top);
        w.invoke_go_to_page(99);
        assert_eq!(w.get_current_page(), 5);
    }

    #[test]
    fn rotate_turns_the_selected_pages_and_undoes() {
        let (w, c, _dir, _) = with_doc(3);
        assert_eq!(w.get_selected_pages(), 0, "nothing to rotate yet");
        w.invoke_rotate_pages(1);
        assert!(!w.get_dirty());
        w.invoke_thumb_clicked(0, false, false);
        w.invoke_thumb_clicked(2, true, false);
        assert_eq!(w.get_selected_pages(), 2);
        let rot = |p: usize| {
            c.borrow()
                .doc
                .clone()
                .unwrap()
                .lock()
                .unwrap()
                .rotation(p)
                .unwrap()
        };
        w.invoke_rotate_pages(1);
        assert_eq!((rot(0), rot(1), rot(2)), (1, 0, 1));
        assert!(w.get_dirty());
        assert_eq!(w.get_selected_pages(), 2, "still selected for another turn");
        // The page is now shown landscape.
        let (pw, ph) = c.borrow().layout.sizes[0];
        assert!(pw > ph, "{pw} x {ph}");
        w.invoke_rotate_pages(-1);
        w.invoke_rotate_pages(-1);
        assert_eq!(rot(0), 3);
        w.invoke_undo();
        w.invoke_undo();
        assert_eq!(rot(0), 1);
        w.invoke_undo();
        assert_eq!(rot(0), 0);
        assert!(!w.get_dirty());
    }

    #[test]
    fn thumbnail_clicks_select_toggle_and_extend() {
        let (w, c, _dir, _) = with_doc(6);
        w.invoke_thumb_clicked(1, false, false);
        w.invoke_thumb_clicked(3, false, true);
        assert_eq!(c.borrow().selection, BTreeSet::from([1, 2, 3]));
        w.invoke_thumb_clicked(2, true, false);
        assert_eq!(c.borrow().selection, BTreeSet::from([1, 3]));
        assert!(w.get_thumbs().row_data(3).unwrap().selected);
        assert!(!w.get_thumbs().row_data(2).unwrap().selected);
        w.invoke_show_range_dialog(RangeOp::Remove);
        assert_eq!(
            w.get_range_pages(),
            "2,4",
            "the dialog starts with the selection"
        );
    }

    #[test]
    fn removing_pages_marks_the_document_edited_and_save_writes_it() {
        let (w, c, _dir, path) = with_doc(4);
        w.invoke_show_range_dialog(RangeOp::Remove);
        w.set_range_pages("2-3".into());
        w.invoke_range_ok();
        assert_eq!(w.get_range_op(), RangeOp::None);
        assert_eq!(w.get_page_count(), 2);
        assert!(w.get_dirty());
        assert!(w.get_window_title().contains("Edited"));
        w.invoke_save();
        assert!(!w.get_dirty());
        assert_eq!(page_numbers(&Document::open(&path).unwrap()), vec![1, 4]);
        drop(c);
    }

    #[test]
    fn reordering_pages_is_one_undo_step_and_save_writes_it() {
        let (w, c, _dir, path) = with_doc(4);
        w.invoke_show_range_dialog(RangeOp::Reorder);
        assert_eq!(w.get_range_pages(), "reverse");
        w.set_range_pages("1,1,2".into());
        w.invoke_range_ok();
        assert!(
            w.get_range_error().contains("twice"),
            "{}",
            w.get_range_error()
        );
        w.set_range_pages("3,rest".into());
        w.invoke_range_ok();
        assert_eq!(w.get_range_op(), RangeOp::None);
        assert!(w.get_dirty());
        w.invoke_save();
        assert_eq!(
            page_numbers(&Document::open(&path).unwrap()),
            vec![3, 1, 2, 4]
        );
        w.invoke_undo();
        w.invoke_save();
        assert_eq!(
            page_numbers(&Document::open(&path).unwrap()),
            vec![1, 2, 3, 4]
        );
        drop(c);
    }

    #[test]
    fn bad_ranges_and_removing_everything_show_an_error_in_the_dialog() {
        let (w, _c, _dir, _) = with_doc(2);
        w.invoke_show_range_dialog(RangeOp::Remove);
        w.set_range_pages("7".into());
        w.invoke_range_ok();
        assert!(w.get_range_error().contains("out of range"));
        w.set_range_pages("1-2".into());
        w.invoke_range_ok();
        assert!(w.get_range_error().contains("at least one page"));
        assert_eq!(w.get_range_op(), RangeOp::Remove, "the dialog stays open");
        assert_eq!(w.get_page_count(), 2);
    }

    #[test]
    fn image_export_offers_formats_and_rejects_a_bad_resolution() {
        let (w, _c, _dir, _) = with_doc(1);
        w.invoke_show_range_dialog(RangeOp::ExportImages);
        assert_eq!(w.get_range_pages(), "1-1");
        assert_eq!(w.get_range_extra(), "150");
        w.set_range_extra("5000".into());
        w.invoke_range_ok();
        assert!(w.get_range_error().contains("1200"));
        // The formats this platform writes, in alphabetical order, with PNG chosen.
        let names: Vec<String> = (0..w.get_range_choices().row_count())
            .map(|i| w.get_range_choices().row_data(i).unwrap().to_string())
            .collect();
        if cfg!(target_os = "macos") {
            assert_eq!(names, ["HEIC", "JPEG", "JPEG 2000", "PNG", "TIFF"]);
        } else {
            assert_eq!(names, ["JPEG", "PNG", "TIFF"]);
        }
        assert_eq!(names[w.get_range_choice() as usize], "PNG");
    }

    #[test]
    fn split_validates_its_fields() {
        let (w, _c, _dir, _) = with_doc(3);
        w.invoke_show_split();
        assert!(w.get_split_open());
        w.set_split_mode(0);
        w.set_split_every("0".into());
        w.invoke_split_ok();
        assert!(w.get_split_error().contains("how many pages"));
        w.set_split_mode(1);
        w.set_split_ranges("1-2; 9".into());
        w.invoke_split_ok();
        assert!(w.get_split_error().contains("out of range"));
    }

    #[test]
    fn closing_an_edited_document_asks_first() {
        let (w, c, _dir, _) = with_doc(3);
        c.borrow_mut().remove_pages(&[0]).unwrap();
        w.invoke_close_doc();
        assert!(w.get_show_unsaved());
        assert!(w.get_doc_loaded());
        w.invoke_unsaved_cancel();
        assert!(!w.get_show_unsaved());
        w.invoke_close_doc();
        w.invoke_unsaved_discard();
        assert!(!w.get_doc_loaded());
        assert_eq!(w.get_window_title(), "PumaPDF");
    }

    #[test]
    fn a_file_that_is_not_a_pdf_shows_a_message() {
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.pdf");
        std::fs::write(&path, b"not a pdf").unwrap();
        open_path(&c, path);
        assert!(w.get_show_message());
        assert!(!w.get_doc_loaded());
    }

    /// Pixel position on `page` of the point (`x`, `y`) in PDF points.
    fn px(c: &Shared, page: usize, x: f32, y: f32) -> (f32, f32) {
        let ctl = c.borrow();
        let k = ctl.layout.sizes[page].0 / ctl.page_pts[page].0;
        (x * k, (ctl.page_pts[page].1 - y) * k)
    }

    /// Drag on `page` between two points given in PDF points.
    fn drag(w: &MainWindow, c: &Shared, page: usize, a: (f32, f32), b: (f32, f32)) {
        let (x0, y0) = px(c, page, a.0, a.1);
        let (x1, y1) = px(c, page, b.0, b.1);
        w.invoke_page_drag(page as i32, x0, y0, x1, y1);
    }

    fn wait_task(c: &Shared) -> TaskMsg {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            if let Ok(m) = c.borrow().tasks_rx.try_recv() {
                return m;
            }
            assert!(std::time::Instant::now() < deadline, "no task result");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn dragging_over_text_selects_it_and_draws_the_selection() {
        let (w, c, _dir, _) = with_doc(2);
        drag(&w, &c, 0, (60.0, 730.0), (250.0, 690.0));
        assert_eq!(c.borrow().tools.selection_text.trim(), "Page 1");
        assert!(w.get_has_selection());
        let kinds: Vec<i32> = (0..w.get_marks().row_count())
            .map(|i| w.get_marks().row_data(i).unwrap().kind)
            .collect();
        assert!(kinds.contains(&tools::MARK_SELECTION) && kinds.contains(&tools::MARK_REGION));
        // A click clears it.
        drag(&w, &c, 0, (300.0, 300.0), (300.0, 300.0));
        assert!(!w.get_has_selection());
        assert_eq!(w.get_marks().row_count(), 0);
    }

    #[test]
    fn find_counts_hits_and_steps_through_them() {
        let (w, c, _dir, _) = with_doc(3);
        w.invoke_find("page".into());
        assert_eq!(w.get_find_status(), "1 of 3");
        w.invoke_find_step(false);
        assert_eq!(w.get_find_status(), "2 of 3");
        w.invoke_find_step(true);
        w.invoke_find_step(true);
        assert_eq!(w.get_find_status(), "3 of 3");
        assert_eq!(c.borrow().tools.hits.len(), 3);
        w.invoke_find("nothing like this".into());
        assert_eq!(w.get_find_status(), "Not found");
    }

    #[test]
    fn find_shows_only_pages_with_a_match_and_selects_the_current_one() {
        let (w, c, _dir, _) = with_doc(6);
        let hidden = || -> Vec<bool> {
            let t = w.get_thumbs();
            (0..t.row_count())
                .map(|i| t.row_data(i).unwrap().hidden)
                .collect()
        };
        w.invoke_find("4".into());
        assert_eq!(c.borrow().tools.hits.len(), 1, "one page has a 4");
        assert_eq!(hidden(), [true, true, true, false, true, true]);
        assert!(w.get_thumbs().row_data(3).unwrap().selected);
        // A search with no match leaves every page in the column.
        w.invoke_find("nothing like this".into());
        assert!(hidden().iter().all(|h| !h));
        // Stepping selects the page of each match.
        w.invoke_find("page".into());
        assert!(hidden().iter().all(|h| !h));
        w.invoke_find_step(false);
        assert_eq!(
            c.borrow().selection.iter().copied().collect::<Vec<_>>(),
            [1]
        );
        assert!(w.get_thumbs().row_data(1).unwrap().selected);
        assert!(!w.get_thumbs().row_data(0).unwrap().selected);
        // Done clears the search and brings every page back.
        w.invoke_find("4".into());
        w.invoke_find("".into());
        assert!(hidden().iter().all(|h| !h));
    }

    #[test]
    fn each_pdf_opens_in_its_own_window() {
        let (w, c, dir, _) = with_doc(1);
        WINDOWS.with(|ws| ws.borrow_mut().push((w.clone_strong(), c.clone())));
        set_active(&c);
        let second = dir.path().join("second.pdf");
        numbered_pdf(3).save(&second).unwrap();
        open_somewhere(&c, second);
        let all = windows();
        assert_eq!(all.len(), 2);
        // The Window menu lists both, in every window, and knows which is which.
        let names = |w: &MainWindow| -> Vec<String> {
            let m = w.get_window_names();
            (0..m.row_count())
                .map(|i| m.row_data(i).unwrap().to_string())
                .collect()
        };
        let w2 = all[1].borrow().window();
        assert_eq!(names(&w), ["sample.pdf", "second.pdf"]);
        assert_eq!(names(&w2), names(&w));
        assert_eq!((w.get_window_index(), w2.get_window_index()), (0, 1));
        // Next Window from the last one wraps around to the first.
        w2.invoke_window_command(2);
        assert!(Rc::ptr_eq(&active().unwrap(), &c));
        assert_eq!(c.borrow().page_count(), 1, "the first window keeps its PDF");
        assert_eq!(all[1].borrow().page_count(), 3);
        // Edits stay in their window.
        all[1].borrow_mut().remove_pages(&[0]).unwrap();
        assert!(all[1].borrow().dirty && !c.borrow().dirty);
        // Settings changes reach the other window.
        c.borrow_mut().settings.png_dpi = 300;
        c.borrow().share_settings();
        assert_eq!(all[1].borrow().settings.png_dpi, 300);
        // Close asks about the unsaved window; the clean one just closes.
        assert!(names(&w)[1].ends_with("Edited"));
        w2.invoke_close_doc();
        assert!(w2.get_show_unsaved());
        w.invoke_close_doc();
        assert_eq!(windows().len(), 1);
        assert_eq!(names(&w2).len(), 1);
        WINDOWS.with(|ws| ws.borrow_mut().clear());
    }

    #[test]
    fn go_to_page_dialog_jumps_to_the_typed_page() {
        let (w, _c, _dir, _) = with_doc(18);
        w.invoke_open_go_to_page();
        assert!(w.get_show_go_to_page());
        assert_eq!(w.get_go_to_page_text(), "1");
        let go = || {
            ElementHandle::find_by_accessible_label(&w, "Go")
                .next()
                .unwrap()
        };
        w.set_go_to_page_text("40".into());
        go().invoke_accessible_default_action();
        assert!(w.get_show_go_to_page(), "out of range: stays open");
        w.set_go_to_page_text("5".into());
        go().invoke_accessible_default_action();
        assert!(!w.get_show_go_to_page());
        assert_eq!(w.get_current_page(), 5);
    }

    #[test]
    fn closing_or_quitting_with_changes_asks_to_save() {
        let (w, c, _dir, _) = with_doc(2);
        WINDOWS.with(|ws| ws.borrow_mut().push((w.clone_strong(), c.clone())));
        c.borrow_mut().remove_pages(&[0]).unwrap();
        assert!(w.get_dirty());
        // The window's close button.
        w.window()
            .dispatch_event_with_result(slint::platform::WindowEvent::CloseRequested)
            .unwrap();
        assert!(w.get_show_unsaved());
        assert_eq!(windows().len(), 1, "still open while asking");
        w.invoke_unsaved_cancel();
        assert!(!w.get_show_unsaved());
        assert_eq!(windows().len(), 1, "Cancel keeps the window");
        // Quit asks too.
        w.invoke_quit();
        assert!(w.get_show_unsaved());
        w.invoke_unsaved_cancel();
        assert!(w.get_dirty(), "nothing was lost");
        WINDOWS.with(|ws| ws.borrow_mut().clear());
    }

    #[test]
    fn new_documents_start_empty_and_take_dropped_files() {
        let (w, c) = window();
        w.invoke_new_document();
        assert!(w.get_doc_loaded());
        assert_eq!(w.get_page_count(), 0);
        assert_eq!(w.get_doc_title(), "Untitled.pdf");
        let dir = tempfile::tempdir().unwrap();
        let three = dir.path().join("three.pdf");
        numbered_pdf(3).save(&three).unwrap();
        let png = dir.path().join("photo.png");
        image::RgbaImage::from_pixel(40, 30, image::Rgba([0, 0, 255, 255]))
            .save(&png)
            .unwrap();
        // Nothing to save while there are no pages.
        c.borrow_mut().save_to(dir.path().join("empty.pdf"));
        assert!(w.get_show_message());
        w.set_show_message(false);
        // Hovering over the (empty) column shows the line at the top.
        let (px, py) = (w.get_thumbs_panel_x(), w.get_thumbs_panel_y());
        c.borrow_mut().drop_hover(Some((px + 20.0, py + 30.0)));
        assert_eq!(c.borrow().drops.at, Some(0));
        assert!(w.get_drop_line_y() >= 0.0);
        c.borrow_mut().drop_files(Some(0), vec![three.clone()]);
        assert_eq!(w.get_page_count(), 3);
        // A redaction mark on page 2 moves down when pages go in before it.
        c.borrow_mut()
            .tools
            .redact_marks
            .push((1, pumapdf_core::Rect::new(10.0, 10.0, 50.0, 50.0)));
        // Between the first and second thumbnails.
        let t0 = w.get_thumbs().row_data(0).unwrap().height;
        c.borrow_mut()
            .drop_hover(Some((px + 20.0, py + 10.0 + t0 + 26.0 + 8.0)));
        assert_eq!(c.borrow().drops.at, Some(1));
        // Outside the column: nowhere to drop.
        c.borrow_mut().drop_hover(Some((px + 600.0, py + 30.0)));
        assert_eq!(c.borrow().drops.at, None);
        c.borrow_mut()
            .drop_files(Some(1), vec![png.clone(), dir.path().join("notes.txt")]);
        assert_eq!(w.get_page_count(), 4);
        assert_eq!(c.borrow().tools.redact_marks[0].0, 2);
        assert_eq!(
            c.borrow().selection,
            BTreeSet::from([1]),
            "the new page is selected"
        );
        let doc = c.borrow().doc.clone().unwrap();
        let (pw, ph) = doc.lock().unwrap().page_size(1).unwrap();
        assert!(
            pw > ph,
            "a landscape image gets a landscape page: {pw} x {ph}"
        );
        assert!(doc.lock().unwrap().page_text(2).unwrap().contains("Page 2"));
        // One undo removes the image page again.
        w.invoke_undo();
        assert_eq!(w.get_page_count(), 3);
    }

    #[test]
    fn import_goes_after_the_last_selected_page_or_at_the_end() {
        let (w, c, dir, _) = with_doc(4);
        assert_eq!(c.borrow().import_position(), 4);
        assert_eq!(w.get_last_selected_page(), 0);
        w.invoke_thumb_clicked(0, false, false);
        w.invoke_thumb_clicked(2, true, false);
        assert_eq!(w.get_last_selected_page(), 3);
        assert_eq!(c.borrow().import_position(), 3);
        let extra = dir.path().join("extra.pdf");
        numbered_pdf(2).save(&extra).unwrap();
        let at = c.borrow().import_position();
        c.borrow_mut().insert_files(at, &[extra]);
        assert_eq!(w.get_page_count(), 6);
        let doc = c.borrow().doc.clone().unwrap();
        let d = doc.lock().unwrap();
        // 1, 2, 3, extra 1, extra 2, 4
        assert!(d.page_text(3).unwrap().contains("Page 1"));
        assert!(d.page_text(5).unwrap().contains("Page 4"));
    }

    #[test]
    fn dragging_thumbnails_reorders_the_pages() {
        let (w, c, _dir, _) = with_doc(4);
        c.borrow_mut()
            .tools
            .redact_marks
            .push((0, pumapdf_core::Rect::new(10.0, 10.0, 50.0, 50.0)));
        w.invoke_thumb_clicked(0, false, false);
        w.invoke_thumb_clicked(1, true, false);
        // Drag below the last thumbnail: to the end.
        let py = w.get_thumbs_panel_y();
        let t = w.get_thumbs().row_data(0).unwrap().height + 26.0 + 10.0;
        w.invoke_thumb_drag(py + 10.0 + 4.0 * t + 5.0);
        assert!(w.get_drop_line_y() >= 0.0, "the line shows where they go");
        w.invoke_thumb_drop();
        assert!(w.get_drop_line_y() < 0.0);
        let texts = || -> Vec<String> {
            let doc = c.borrow().doc.clone().unwrap();
            let d = doc.lock().unwrap();
            (0..4)
                .map(|p| d.page_text(p).unwrap().trim().to_string())
                .collect()
        };
        assert_eq!(texts(), ["Page 3", "Page 4", "Page 1", "Page 2"]);
        assert_eq!(
            c.borrow().selection,
            BTreeSet::from([2, 3]),
            "they stay selected"
        );
        assert_eq!(
            c.borrow().tools.redact_marks[0].0,
            2,
            "marks move with their page"
        );
        assert!(w.get_dirty());
        // Dropping where they already are changes nothing.
        w.invoke_thumb_drag(py + 10.0 + 4.0 * t + 5.0);
        w.invoke_thumb_drop();
        assert_eq!(texts(), ["Page 3", "Page 4", "Page 1", "Page 2"]);
        w.invoke_undo();
        assert_eq!(texts(), ["Page 1", "Page 2", "Page 3", "Page 4"]);
    }

    #[test]
    fn the_contact_sheet_selects_and_reorders_pages() {
        let (w, c, _dir, _) = with_doc(5);
        w.set_show_contact_sheet(true);
        assert!(shown(&w, "Sheet page 5"), "a cell per page");
        ElementHandle::find_by_accessible_label(&w, "Sheet page 2")
            .next()
            .unwrap()
            .invoke_accessible_default_action();
        assert_eq!(c.borrow().selection, BTreeSet::from([1]));
        // Cmd/Ctrl-click adds a page; Shift-click selects a range.
        w.invoke_thumb_clicked(3, true, false);
        assert_eq!(c.borrow().selection, BTreeSet::from([1, 3]));
        w.invoke_thumb_clicked(4, false, true);
        assert_eq!(c.borrow().selection, BTreeSet::from([3, 4]));
        // Dropping in the first gap moves pages 4 and 5 to the front.
        w.invoke_sheet_moved(0);
        let doc = c.borrow().doc.clone().unwrap();
        let order: Vec<String> = (0..5)
            .map(|p| doc.lock().unwrap().page_text(p).unwrap().trim().to_string())
            .collect();
        assert_eq!(order, ["Page 4", "Page 5", "Page 1", "Page 2", "Page 3"]);
        assert!(w.get_show_contact_sheet(), "the sheet stays open");
    }

    #[test]
    fn ocr_adds_a_text_layer_to_scanned_pages_and_undoes() {
        if pumapdf_core::ocr::languages().is_err() {
            eprintln!("no OCR engine here; skipped");
            return;
        }
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        // Page 1 a scan of "Page 1", page 2 real text.
        let picture = numbered_pdf(1).render_dpi(0, 300.0).unwrap();
        let mut scan = Document::new_empty().unwrap();
        scan.insert_image_page(0, &image::DynamicImage::ImageRgba8(picture), (612.0, 792.0))
            .unwrap();
        scan.insert_document(1, &numbered_pdf(1)).unwrap();
        let path = dir.path().join("scan.pdf");
        scan.save(&path).unwrap();
        open_path(&c, path);
        w.invoke_show_ocr();
        assert!(w.get_show_ocr_dialog());
        assert_eq!(w.get_ocr_scope(), 1, "no selection: the whole document");
        assert!(w.get_ocr_languages().row_count() > 0);
        let first = w
            .get_ocr_languages()
            .row_data(w.get_ocr_language() as usize)
            .unwrap();
        assert!(first.starts_with("English"), "{first}");
        w.invoke_ocr_ok();
        assert!(!w.get_show_ocr_dialog());
        assert!(w.get_show_message(), "told that it runs in the background");
        assert!(w.get_message_text().contains("background"));
        w.set_show_message(false);
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            assert!(std::time::Instant::now() < deadline, "OCR did not finish");
            let msg = c.borrow().tasks_rx.try_recv();
            match msg {
                Ok(TaskMsg::Ocred {
                    pages,
                    skipped,
                    words,
                    error,
                }) => {
                    assert_eq!(error, None);
                    assert_eq!(pages, [0]);
                    assert_eq!(skipped, 1, "the text page is skipped");
                    assert!(words >= 2);
                    c.borrow_mut().ocr_done(pages, skipped, words, error);
                    assert!(w.get_show_message(), "told that it is done");
                    assert_eq!(w.get_message_title(), "Text Recognition Done");
                    assert!(w.get_message_text().contains("on 1 page"));
                    break;
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        assert!(w.get_dirty());
        let text = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .page_text(0)
            .unwrap();
        assert!(text.contains("Page"), "{text:?}");
        w.invoke_undo();
        let text = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .page_text(0)
            .unwrap();
        assert!(text.trim().is_empty(), "undone: {text:?}");
    }

    #[test]
    fn undo_and_redo_step_through_edits() {
        let (w, c, _dir, _) = with_doc(3);
        assert!(!w.get_can_undo());
        c.borrow_mut().remove_pages(&[0]).unwrap();
        assert_eq!(w.get_page_count(), 2);
        assert!(w.get_can_undo() && !w.get_can_redo());
        w.invoke_undo();
        assert_eq!(w.get_page_count(), 3);
        assert!(!w.get_dirty(), "back at the saved state");
        assert!(w.get_can_redo());
        w.invoke_redo();
        assert_eq!(w.get_page_count(), 2);
        assert!(w.get_dirty());
    }

    #[test]
    fn ibeam_selects_text_along_the_line() {
        let (w, c, _dir, _) = with_doc(2);
        w.invoke_tool_changed(Tool::Ibeam);
        drag(&w, &c, 0, (60.0, 730.0), (250.0, 690.0));
        assert_eq!(c.borrow().tools.selection_text.trim(), "Page 1");
        assert!(w.get_has_selection());
        let kinds: Vec<i32> = (0..w.get_marks().row_count())
            .map(|i| w.get_marks().row_data(i).unwrap().kind)
            .collect();
        assert!(kinds.contains(&tools::MARK_SELECTION) && !kinds.contains(&tools::MARK_REGION));
        w.invoke_tool_changed(Tool::Select);
        assert!(!w.get_has_selection());
        // While dragging, the text is highlighted as the pointer moves.
        w.invoke_tool_changed(Tool::Ibeam);
        let (x0, y0) = px(&c, 0, 60.0, 710.0);
        let (x1, y1) = px(&c, 0, 110.0, 710.0);
        w.invoke_page_drag_live(0, x0, y0, x1, y1);
        let partial = c.borrow().tools.selection_text.clone();
        assert!(w.get_has_selection());
        assert!(
            !partial.is_empty() && partial.len() < "Page 1".len(),
            "{partial:?}"
        );
    }

    #[test]
    fn redact_text_lines_marks_the_text_dragged_over() {
        let (w, c, _dir, _) = with_doc(1);
        w.invoke_tool_changed(Tool::RedactText);
        let (x0, y0) = px(&c, 0, 60.0, 710.0);
        let (x1, y1) = px(&c, 0, 250.0, 710.0);
        // While dragging, the text shows as bars, and nothing is marked yet.
        w.invoke_page_drag_live(0, x0, y0, x1, y1);
        let kinds = || -> Vec<i32> {
            (0..w.get_marks().row_count())
                .map(|i| w.get_marks().row_data(i).unwrap().kind)
                .collect()
        };
        assert!(kinds().contains(&tools::MARK_REDACT));
        assert_eq!(w.get_redact_count(), 0);
        w.invoke_page_drag(0, x0, y0, x1, y1);
        assert_eq!(w.get_redact_count(), 1, "one bar for one line");
        assert!(!w.get_has_selection());
        let bar = c.borrow().tools.redact_marks[0].1;
        let chars = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .chars(0)
            .unwrap();
        for ch in chars.iter().filter(|ch| !ch.ch.is_whitespace()) {
            let (x, y) = ch.rect.center();
            assert!(bar.contains(x, y), "{:?} is under the bar", ch.ch);
        }
        // Undo removes it; a click on a bar removes it too.
        w.invoke_undo();
        assert_eq!(w.get_redact_count(), 0);
        w.invoke_redo();
        let (cx, cy) = bar.center();
        drag(&w, &c, 0, (cx, cy), (cx, cy));
        assert_eq!(w.get_redact_count(), 0);
    }

    #[test]
    fn redaction_marks_undo_and_are_applied_when_saving() {
        let (w, c, _dir, path) = with_doc(2);
        w.invoke_tool_changed(Tool::Redact);
        // Two boxes, one over "Page 1".
        drag(&w, &c, 0, (60.0, 730.0), (250.0, 690.0));
        drag(&w, &c, 1, (300.0, 300.0), (400.0, 200.0));
        assert_eq!(w.get_redact_count(), 2);
        assert!(w.get_dirty(), "marks are unsaved changes");
        let gray = (0..w.get_marks().row_count())
            .filter(|&i| w.get_marks().row_data(i).unwrap().kind == tools::MARK_REDACT)
            .count();
        assert_eq!(gray, 2);
        w.invoke_undo();
        assert_eq!(w.get_redact_count(), 1);
        w.invoke_undo();
        assert_eq!(w.get_redact_count(), 0);
        assert!(!w.get_dirty(), "back to the saved file");
        w.invoke_redo();
        w.invoke_redo();
        assert_eq!(w.get_redact_count(), 2);
        // Other modes keep them.
        w.invoke_tool_changed(Tool::Select);
        assert_eq!(w.get_redact_count(), 2);
        // Saving warns first; Cancel leaves everything as it was.
        w.invoke_save();
        assert!(w.get_show_redact_dialog());
        w.invoke_redact_cancel();
        assert!(!w.get_show_redact_dialog());
        assert!(Document::open(&path)
            .unwrap()
            .page_text(0)
            .unwrap()
            .contains("Page 1"));
        // Apply and Save writes the redacted file in place.
        w.invoke_save();
        w.invoke_redact_ok();
        match wait_task(&c) {
            TaskMsg::Redacted(p, bytes) => assert!(c.borrow_mut().redacted(p, bytes)),
            TaskMsg::Failed(m) => panic!("{m}"),
            _ => panic!("unexpected message"),
        }
        let saved = Document::open(&path).unwrap();
        assert!(!saved.page_text(0).unwrap().contains("Page 1"));
        assert!(saved.page_text(1).unwrap().contains("Page 2"));
        assert_eq!(w.get_redact_count(), 0);
        assert!(!w.get_dirty());
    }

    #[test]
    fn redacting_search_hits_saves_a_verified_file_without_the_text() {
        let (w, c, dir, _) = with_doc(3);
        w.set_find_text("Page 2".into());
        w.invoke_mark_search_hits();
        assert_eq!(w.get_redact_count(), 1);
        assert_eq!(w.get_redact_pages(), 1);
        // Drawing a box and clicking it removes it again.
        w.invoke_tool_changed(Tool::Redact);
        drag(&w, &c, 0, (300.0, 300.0), (400.0, 200.0));
        assert_eq!(w.get_redact_count(), 2);
        drag(&w, &c, 0, (350.0, 250.0), (350.0, 250.0));
        assert_eq!(w.get_redact_count(), 1);
        let out = dir.path().join("out.pdf");
        c.borrow().apply_redactions(out.clone());
        match wait_task(&c) {
            TaskMsg::Redacted(path, bytes) => assert!(c.borrow_mut().redacted(path, bytes)),
            TaskMsg::Failed(m) => panic!("{m}"),
            _ => panic!("unexpected message"),
        }
        let saved = Document::open(&out).unwrap();
        assert_eq!(saved.page_count(), 3);
        assert!(!saved.page_text(1).unwrap().contains("Page 2"));
        assert!(saved.page_text(0).unwrap().contains("Page 1"));
        assert_eq!(
            w.get_doc_title(),
            "out.pdf",
            "the redacted file is now open"
        );
        assert_eq!(w.get_redact_count(), 0);
    }

    #[test]
    fn add_text_puts_text_where_clicked() {
        let (w, c, _dir, _) = with_doc(1);
        w.invoke_tool_changed(Tool::AddText);
        drag(&w, &c, 0, (100.0, 400.0), (100.0, 400.0));
        assert!(w.get_show_add_text());
        w.set_add_text_text("Hello stamp".into());
        w.set_add_text_color("zz".into());
        w.invoke_add_text_ok();
        assert!(w.get_add_text_error().contains("hex"));
        w.set_add_text_color("1a4fd0".into());
        w.invoke_add_text_ok();
        assert!(!w.get_show_add_text());
        assert!(w.get_dirty());
        let doc = c.borrow().doc.clone().unwrap();
        let chars = doc.lock().unwrap().chars(0).unwrap();
        let h = chars.iter().find(|ch| ch.ch == 'H').expect("stamped text");
        assert!(
            (h.rect.left - 100.0).abs() < 3.0 && (h.rect.top - 400.0).abs() < 3.0,
            "{:?}",
            h.rect
        );
    }

    #[test]
    fn select_object_moves_added_text() {
        let (w, c, _dir, _) = with_doc(1);
        w.invoke_tool_changed(Tool::AddText);
        drag(&w, &c, 0, (100.0, 400.0), (100.0, 400.0));
        w.set_add_text_text("Hello stamp".into());
        w.invoke_add_text_ok();
        let item = || {
            let doc = c.borrow().doc.clone().unwrap();
            let items = doc.lock().unwrap().movable_items(0).unwrap();
            items[0].clone()
        };
        let before = item().rect;
        let (cx, cy) = before.center();
        w.invoke_tool_changed(Tool::Object);
        // A click selects it and draws its box.
        drag(&w, &c, 0, (cx, cy), (cx, cy));
        assert_eq!(w.get_object_page(), 0);
        // Dragging moves it.
        drag(&w, &c, 0, (cx, cy), (cx + 40.0, cy - 30.0));
        let after = item().rect;
        assert!(
            (after.left - before.left - 40.0).abs() < 1.0,
            "{before:?} {after:?}"
        );
        assert!(
            (before.bottom - after.bottom - 30.0).abs() < 1.0,
            "{before:?} {after:?}"
        );
        assert_eq!(w.get_object_page(), 0, "still selected");
        // Another mode forgets the selection.
        w.invoke_tool_changed(Tool::Select);
        assert_eq!(w.get_object_page(), -1);
        // Undo puts it back.
        w.invoke_undo();
        assert!((item().rect.left - before.left).abs() < 1.0);
    }

    #[test]
    fn object_mode_edits_and_deletes_added_text() {
        let (w, c, _dir, _) = with_doc(1);
        w.invoke_tool_changed(Tool::AddText);
        drag(&w, &c, 0, (100.0, 400.0), (100.0, 400.0));
        w.set_add_text_text("Hello".into());
        w.set_add_text_size("20".into());
        w.set_add_text_font(4);
        w.invoke_add_text_ok();
        let items = || {
            let doc = c.borrow().doc.clone().unwrap();
            let items = doc.lock().unwrap().movable_items(0).unwrap();
            items
        };
        let before = items()[0].rect;
        w.invoke_tool_changed(Tool::Object);
        let (cx, cy) = before.center();
        drag(&w, &c, 0, (cx, cy), (cx, cy));
        w.invoke_object_double_click();
        assert!(w.get_show_add_text() && w.get_add_text_editing());
        assert_eq!(w.get_add_text_text(), "Hello");
        assert_eq!(w.get_add_text_size(), "20");
        assert_eq!(w.get_add_text_font(), 4);
        w.set_add_text_text("Goodbye".into());
        w.invoke_add_text_ok();
        assert!(!w.get_show_add_text());
        assert_eq!(items().len(), 1, "replaced, not added");
        let after = items()[0].rect;
        assert!((after.left - before.left).abs() < 1.0 && (after.top - before.top).abs() < 1.0);
        let text = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .page_text(0)
            .unwrap();
        assert!(text.contains("Goodbye") && !text.contains("Hello"));
        // Cut deletes the selected text.
        let (cx, cy) = after.center();
        drag(&w, &c, 0, (cx, cy), (cx, cy));
        assert_eq!(w.get_object_page(), 0);
        w.invoke_edit(1);
        assert!(items().is_empty());
        assert_eq!(w.get_object_page(), -1);
        w.invoke_undo();
        assert_eq!(items().len(), 1);
        // A new text starts empty after an edit.
        w.invoke_tool_changed(Tool::AddText);
        drag(&w, &c, 0, (100.0, 200.0), (100.0, 200.0));
        assert!(w.get_show_add_text() && !w.get_add_text_editing());
        assert_eq!(w.get_add_text_text(), "");
    }

    #[test]
    fn objects_cannot_be_dragged_off_their_page_but_cut_and_paste_moves_them() {
        let (w, c, _dir, _) = with_doc(2);
        w.invoke_tool_changed(Tool::AddText);
        drag(&w, &c, 0, (100.0, 400.0), (100.0, 400.0));
        w.set_add_text_text("Movable".into());
        w.invoke_add_text_ok();
        let items = |p: usize| {
            let doc = c.borrow().doc.clone().unwrap();
            let items = doc.lock().unwrap().movable_items(p).unwrap();
            items
        };
        let before = items(0)[0].rect;
        w.invoke_tool_changed(Tool::Object);
        let (cx, cy) = before.center();
        // Drag far below the page: refused with a message, nothing moves.
        let (x0, y0) = px(&c, 0, cx, cy);
        let below = c.borrow().layout.sizes[0].1 + 50.0;
        w.invoke_page_drag(0, x0, y0, x0, below);
        assert!(w.get_show_message());
        assert!(w.get_message_text().contains("Paste"));
        w.set_show_message(false);
        assert_eq!(items(0)[0].rect, before);
        assert!(!c.borrow().tools.object.is_none(), "still selected");
        // Cut, go to page 2, paste: it lands at the same spot there.
        w.invoke_edit(1);
        assert!(items(0).is_empty());
        w.invoke_go_to_page(2);
        w.invoke_edit(3);
        let moved = items(1);
        assert_eq!(moved.len(), 1);
        assert!((moved[0].rect.left - before.left).abs() < 1.0);
        assert!((moved[0].rect.top - before.top).abs() < 1.0);
        let text = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .page_text(1)
            .unwrap();
        assert!(text.contains("Movable"));
        // Copy and paste on the same page makes a second one, stepped down
        // and right so it does not hide under the first.
        assert!(w.get_can_paste_object());
        w.invoke_edit(2);
        w.invoke_edit(3);
        let both = items(1);
        assert_eq!(both.len(), 2);
        assert!((both[1].rect.left - both[0].rect.left - 12.0).abs() < 1.0);
        assert!((both[0].rect.top - both[1].rect.top - 12.0).abs() < 1.0);
        // A third paste steps again.
        w.invoke_edit(3);
        let three = items(1);
        assert_eq!(three.len(), 3);
        assert!((three[2].rect.left - three[0].rect.left - 24.0).abs() < 1.0);
    }

    #[test]
    fn a_signature_is_cut_and_pasted_onto_another_page() {
        let (w, c, _dir, _) = with_doc(2);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            40,
            10,
            image::Rgba([0, 0, 0, 255]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        c.borrow_mut().set_tool(Tool::Signature);
        c.borrow_mut().tools.signature = Some((png.into_inner(), 0.25));
        drag(&w, &c, 0, (100.0, 300.0), (300.0, 100.0));
        let items = |p: usize| {
            let doc = c.borrow().doc.clone().unwrap();
            let items = doc.lock().unwrap().movable_items(p).unwrap();
            items
        };
        let before = items(0)[0].rect;
        w.invoke_tool_changed(Tool::Object);
        let (cx, cy) = before.center();
        drag(&w, &c, 0, (cx, cy), (cx, cy));
        w.invoke_edit(1);
        assert!(items(0).is_empty());
        w.invoke_go_to_page(2);
        w.invoke_edit(3);
        let after = items(1)[0].rect;
        assert!(
            (after.left - before.left).abs() < 1.0 && (after.width() - before.width()).abs() < 1.0
        );
        let img = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .render(1, 1.0)
            .unwrap();
        assert_eq!(img.get_pixel(200, 792 - 200).0[0], 0, "drawn on page 2");
        // Copy and paste with the pasted signature still selected.
        assert_eq!(c.borrow().tools.object.as_ref().map(|o| o.0), Some(1));
        w.invoke_edit(2);
        w.invoke_edit(3);
        let two = items(1);
        assert_eq!(two.len(), 2, "{two:?}");
        assert!(
            (two[1].rect.left - two[0].rect.left - 12.0).abs() < 1.0,
            "{two:?}"
        );
    }

    #[test]
    fn placing_a_signature_keeps_its_proportions() {
        let (w, c, _dir, _) = with_doc(1);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            40,
            10,
            image::Rgba([0, 0, 0, 255]),
        ))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
        c.borrow_mut().set_tool(Tool::Signature);
        c.borrow_mut().tools.signature = Some((png.into_inner(), 0.25));
        drag(&w, &c, 0, (100.0, 300.0), (300.0, 100.0));
        assert!(w.get_dirty());
        let img = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .render(0, 1.0)
            .unwrap();
        // 200 pt wide box -> 200 x 50 image centered at y = 200 pt.
        assert_eq!(
            img.get_pixel(200, 792 - 200).0[0],
            0,
            "inside the signature"
        );
        assert_eq!(
            img.get_pixel(200, 792 - 240).0[0],
            255,
            "above it stays white"
        );
    }

    #[test]
    fn the_form_dialog_fills_fields() {
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("form.pdf");
        std::fs::write(&path, pumapdf_core::document::testing::form_pdf_bytes()).unwrap();
        open_path(&c, path);
        w.invoke_show_form();
        assert!(w.get_show_form_dialog());
        let rows = w.get_form_fields();
        let name = (0..rows.row_count())
            .find(|&i| rows.row_data(i).unwrap().name == "name")
            .unwrap();
        let agree = (0..rows.row_count())
            .find(|&i| rows.row_data(i).unwrap().name == "agree")
            .unwrap();
        w.invoke_form_text_edited(name as i32, "Grace".into());
        w.invoke_form_check_toggled(agree as i32, true);
        w.invoke_form_ok();
        assert!(!w.get_show_form_dialog(), "{}", w.get_form_error());
        assert!(w.get_dirty());
        let fields = c
            .borrow()
            .doc
            .clone()
            .unwrap()
            .lock()
            .unwrap()
            .form_fields()
            .unwrap();
        let get = |n: &str| fields.iter().find(|f| f.name == n).unwrap().value.clone();
        assert_eq!(get("name").as_deref(), Some("Grace"));
        assert!(get("agree").is_some());
    }

    #[test]
    fn interact_mode_clicks_checkboxes_and_fills_fields() {
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("form.pdf");
        std::fs::write(&path, pumapdf_core::document::testing::form_pdf_bytes()).unwrap();
        open_path(&c, path);
        w.invoke_tool_changed(Tool::Interact);
        let click = |x: f32, y: f32| {
            let (px, py) = px(&c, 0, x, y);
            w.invoke_page_drag(0, px, py, px, py);
        };
        let widgets = || {
            let doc = c.borrow().doc.clone().unwrap();
            let found = doc.lock().unwrap().form_widgets().unwrap();
            found
        };
        // The pointer turns into a hand over a control, not over blank paper.
        let hover = |x: f32, y: f32| {
            let (px, py) = px(&c, 0, x, y);
            w.invoke_page_hover(0, px, py);
            w.get_hover_hand()
        };
        assert!(hover(82.0, 660.0));
        assert!(!hover(400.0, 300.0));
        assert!(!hover(100.0, 510.0), "a read-only field is not a target");

        // A checkbox toggles with one click, and undo restores it.
        click(82.0, 660.0);
        assert!(widgets().iter().any(|f| f.name == "agree" && f.checked));
        assert!(w.get_dirty());
        c.borrow_mut().step_history(-1);
        assert!(widgets().iter().any(|f| f.name == "agree" && !f.checked));

        // A radio button is selected by clicking it.
        click(122.0, 560.0);
        let on: Vec<_> = widgets()
            .into_iter()
            .filter(|f| f.kind == pumapdf_core::FieldKind::Radio && f.checked)
            .filter_map(|f| f.export)
            .collect();
        assert_eq!(on, ["large"]);

        // A text field asks for its text in a dialog.
        click(100.0, 710.0);
        assert!(w.get_show_field_dialog());
        assert!(!w.get_field_choice());
        assert_eq!(w.get_field_text(), "Ada");
        w.set_field_text("Grace".into());
        w.invoke_field_ok();
        assert!(!w.get_show_field_dialog());
        assert!(widgets()
            .iter()
            .any(|f| f.name == "name" && f.value.as_deref() == Some("Grace")));

        // A combo box asks for one of its choices.
        click(100.0, 610.0);
        assert!(w.get_show_field_dialog() && w.get_field_choice());
        assert_eq!(w.get_field_options().row_count(), 3);
        w.set_field_selected(1);
        w.invoke_field_ok();
        assert!(widgets()
            .iter()
            .any(|f| f.name == "country" && f.value.as_deref() == Some("France")));

        // A read-only field does nothing.
        click(100.0, 510.0);
        assert!(!w.get_show_field_dialog());
    }

    #[test]
    fn ai_settings_round_trip_and_enable_the_ai_tools() {
        let (w, c) = window();
        assert!(
            !w.get_ai_ready()
                || std::env::var("OPENAI_API_KEY").is_ok()
                || std::env::var("PUMAPDF_AI_KEY").is_ok()
        );
        w.set_ai_provider(0);
        w.set_ai_base_url("http://localhost:11434/v1".into());
        w.set_ai_model("llava".into());
        c.borrow_mut().read_ai_settings();
        assert!(w.get_ai_ready());
        assert_eq!(c.borrow().settings.ai.model, "llava");
    }

    #[test]
    fn the_models_are_asked_for_only_once_a_service_is_set_up() {
        use pumapdf_ai::{AiConfig, Provider};
        let key_in_env =
            std::env::var("OPENAI_API_KEY").is_ok() || std::env::var("PUMAPDF_AI_KEY").is_ok();
        if !key_in_env {
            assert_eq!(tools::lookup_target(&AiConfig::default()), None);
        }
        // A typed address is used as it is, without a trailing slash.
        let local = AiConfig {
            base_url: "http://localhost:11434/v1/".into(),
            ..AiConfig::default()
        };
        assert_eq!(
            tools::lookup_target(&local).map(|t| t.0).as_deref(),
            Some("http://localhost:11434/v1")
        );
        // A key alone means the service's own address.
        let anthropic = AiConfig {
            provider: Provider::Anthropic,
            api_key: "ak-test".into(),
            ..AiConfig::default()
        };
        assert_eq!(
            tools::lookup_target(&anthropic),
            Some(("https://api.anthropic.com".into(), "ak-test".into()))
        );
        let openai = AiConfig {
            api_key: "sk-test".into(),
            ..AiConfig::default()
        };
        assert_eq!(
            tools::lookup_target(&openai).map(|t| t.0).as_deref(),
            Some("https://api.openai.com/v1")
        );
    }

    #[test]
    fn picking_anthropic_fills_in_its_endpoint_and_keeps_a_typed_one() {
        let (w, c) = window();
        open_settings(&c.borrow());
        // Nothing typed: Anthropic's address goes in, and back out again.
        w.set_ai_provider(1);
        w.invoke_ai_service_changed(1);
        assert_eq!(w.get_ai_base_url(), "https://api.anthropic.com/v1");
        w.set_ai_provider(0);
        w.invoke_ai_service_changed(0);
        assert_eq!(w.get_ai_base_url(), "");
        // An address the user typed is never overwritten.
        w.set_ai_base_url("http://localhost:11434/v1".into());
        w.set_ai_provider(1);
        w.invoke_ai_service_changed(1);
        assert_eq!(w.get_ai_base_url(), "http://localhost:11434/v1");
        // What is shown is what is saved.
        w.set_ai_base_url("".into());
        w.invoke_ai_service_changed(1);
        c.borrow_mut().read_ai_settings();
        let ai = c.borrow().settings.ai.clone();
        assert_eq!(ai.provider, pumapdf_ai::Provider::Anthropic);
        assert_eq!(ai.base_url, "https://api.anthropic.com/v1");
    }

    #[test]
    fn kiro_cli_keeps_its_path_apart_from_the_web_address() {
        let (w, c) = window();
        open_settings(&c.borrow());
        w.set_ai_base_url("http://localhost:11434/v1".into());
        w.set_ai_provider(0);
        c.borrow_mut().read_ai_settings();
        // Picking Kiro CLI swaps the URL for the (empty) saved path.
        w.set_ai_provider(2);
        w.invoke_ai_service_changed(2);
        assert_eq!(w.get_ai_base_url(), "");
        w.set_ai_base_url("/opt/kiro/kiro-cli".into());
        c.borrow_mut().read_ai_settings();
        let ai = c.borrow().settings.ai.clone();
        assert_eq!(ai.provider, pumapdf_ai::Provider::KiroCli);
        assert_eq!(ai.cli_path, "/opt/kiro/kiro-cli");
        assert_eq!(ai.base_url, "http://localhost:11434/v1");
        // A path that does not exist means the AI tools stay off.
        assert!(!w.get_ai_ready());
        // Back to a web service: the saved URL returns, the path is not used as one.
        w.set_ai_provider(0);
        w.invoke_ai_service_changed(0);
        assert_eq!(w.get_ai_base_url(), "http://localhost:11434/v1");
        // Kiro CLI has no HTTP model lookup.
        let kiro = pumapdf_ai::AiConfig {
            provider: pumapdf_ai::Provider::KiroCli,
            api_key: "k".into(),
            ..Default::default()
        };
        assert_eq!(tools::lookup_target(&kiro), None);
    }

    #[test]
    fn settings_show_the_ai_rows_with_the_model_as_a_text_field() {
        let (w, c) = window();
        open_settings(&c.borrow());
        for label in ["AI endpoint", "AI API key", "AI model name", "Refresh"] {
            assert!(shown(&w, label), "{label}");
        }
        assert_eq!(w.get_ai_models().row_count(), 0);
        // With nothing set up, opening Settings asks nobody, and says nothing.
        if std::env::var("OPENAI_API_KEY").is_err() && std::env::var("PUMAPDF_AI_KEY").is_err() {
            w.invoke_ai_lookup();
            assert!(!w.get_ai_loading());
            assert_eq!(w.get_ai_status(), "");
        }
    }

    /// Serve `body` as JSON to every request on a free local port; returns the
    /// address and the request heads received.
    fn fake_ai_server(body: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).to_string());
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, seen)
    }

    /// Run the event loop until the running lookup has delivered (at most 10 s).
    fn wait_for_lookup(w: &MainWindow) {
        let weak = w.as_weak();
        let poll = slint::Timer::default();
        poll.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(10),
            move || {
                if !weak.unwrap().get_ai_loading() {
                    slint::quit_event_loop().unwrap();
                }
            },
        );
        let give_up = slint::Timer::default();
        give_up.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(10),
            || slint::quit_event_loop().unwrap(),
        );
        slint::run_event_loop().unwrap();
        assert!(!w.get_ai_loading(), "the lookup did not finish");
    }

    fn popups(w: &MainWindow) -> usize {
        ElementHandle::find_by_element_type_name(w, "ComboBox").count()
    }

    /// The testing backend with an event loop (which the lookup needs to
    /// deliver its answer) can be set up once per process, so both scenarios
    /// run in this one test.
    #[test]
    fn the_model_becomes_a_popup_of_the_models_at_the_service() {
        i_slint_backend_testing::init_integration_test_with_system_time();
        let new_window = || {
            let (w, c) = build(Settings::default()).unwrap();
            w.window().set_size(slint::LogicalSize::new(1000.0, 800.0));
            w.show().unwrap();
            (w, c)
        };

        // A local OpenAI-compatible server (Ollama, LM Studio) needs no key.
        let (base, seen) =
            fake_ai_server(r#"{"data":[{"id":"llava"},{"id":"gpt-4o-mini"},{"id":"llama3"}]}"#);
        let (w, c) = new_window();
        open_settings(&c.borrow());
        let before = popups(&w);
        w.set_ai_base_url(base.into());
        w.set_ai_model("llava".into());
        w.invoke_ai_lookup();
        assert!(w.get_ai_loading(), "the lookup runs in the background");
        wait_for_lookup(&w);
        let names: Vec<String> = (0..w.get_ai_models().row_count())
            .map(|i| w.get_ai_models().row_data(i).unwrap().to_string())
            .collect();
        assert_eq!(names, ["gpt-4o-mini", "llama3", "llava"]);
        assert_eq!(w.get_ai_model_index(), 2, "the saved model is selected");
        assert_eq!(w.get_ai_status(), "3 models found.");
        assert_eq!(popups(&w), before + 1, "Model is now a popup");
        assert!(!shown(&w, "AI model name"));
        let head = seen.lock().unwrap()[0].to_lowercase();
        assert!(head.starts_with("get /v1/models "), "{head}");
        assert!(!head.contains("authorization"), "no key, no header: {head}");
        // Saving keeps the settings the old fields held.
        c.borrow_mut().read_ai_settings();
        let ai = c.borrow().settings.ai.clone();
        assert_eq!(ai.model, "llava");
        assert!(ai.base_url.starts_with("http://127.0.0.1:"));

        // A typed key is sent, and an unreachable service leaves the text
        // field with the typed model and says why.
        let (base, seen) = fake_ai_server(r#"{"data":[{"id":"m1"}]}"#);
        let (w, c) = new_window();
        open_settings(&c.borrow());
        w.set_ai_base_url(base.into());
        w.set_ai_key("sk-test".into());
        w.invoke_ai_lookup();
        wait_for_lookup(&w);
        let head = seen.lock().unwrap()[0].to_lowercase();
        assert!(head.contains("authorization: bearer sk-test"), "{head}");
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        w.set_ai_base_url(format!("http://127.0.0.1:{port}").into());
        w.set_ai_model("my-model".into());
        w.invoke_ai_lookup();
        wait_for_lookup(&w);
        assert_eq!(w.get_ai_models().row_count(), 0);
        assert!(w.get_ai_status_is_error());
        assert!(w.get_ai_status().starts_with("Can't reach 127.0.0.1:"));
        assert!(shown(&w, "AI model name"), "the model can still be typed");
        assert_eq!(w.get_ai_model(), "my-model");

        // Cancel puts the saved settings back and forgets the list.
        w.invoke_settings_cancel();
        assert_eq!(w.get_ai_base_url(), "");
        assert_eq!(w.get_ai_models().row_count(), 0);
        assert_eq!(w.get_ai_status(), "");
        drop(c);
    }

    /// A 3-page numbered document whose page 2 is rotated 90 degrees.
    fn rotated_doc() -> (MainWindow, Shared, tempfile::TempDir) {
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rot.pdf");
        let mut doc = numbered_pdf(3);
        doc.set_rotation(1, 1).unwrap();
        doc.save(&path).unwrap();
        open_path(&c, path);
        (w, c, dir)
    }

    #[test]
    fn selection_and_marks_follow_page_rotation() {
        let (w, c, _dir) = rotated_doc();
        let (pw, ph) = c.borrow().page_pts[1];
        assert!(pw > ph, "page 2 shows landscape");
        // Find "Page 2", then drag over the hit's mark as drawn on screen.
        w.invoke_find("Page 2".into());
        let m = (0..w.get_marks().row_count())
            .map(|i| w.get_marks().row_data(i).unwrap())
            .find(|m| m.kind == tools::MARK_CURRENT_HIT)
            .unwrap();
        assert!(
            m.height > m.width,
            "rotated text runs down the screen ({} x {})",
            m.width,
            m.height
        );
        let top = c.borrow().layout.ys[1];
        w.invoke_find("".into());
        w.invoke_page_drag(
            1,
            m.x - 4.0,
            m.y - top - 4.0,
            m.x + m.width + 4.0,
            m.y - top + m.height + 4.0,
        );
        assert_eq!(c.borrow().tools.selection_text.trim(), "Page 2");
    }

    #[test]
    fn redaction_works_on_a_rotated_page() {
        let (w, c, dir) = rotated_doc();
        w.set_find_text("Page 2".into());
        w.invoke_mark_search_hits();
        assert_eq!(w.get_redact_count(), 1);
        let out = dir.path().join("out.pdf");
        c.borrow().apply_redactions(out.clone());
        match wait_task(&c) {
            TaskMsg::Redacted(path, bytes) => assert!(c.borrow_mut().redacted(path, bytes)),
            TaskMsg::Failed(m) => panic!("{m}"),
            _ => panic!("unexpected message"),
        }
        let saved = Document::open(&out).unwrap();
        assert!(!saved.page_text(1).unwrap().contains("Page 2"));
        assert!(saved.page_text(2).unwrap().contains("Page 3"));
    }

    #[test]
    fn add_text_reads_upright_on_a_rotated_page() {
        let (w, c, _dir) = rotated_doc();
        w.invoke_tool_changed(Tool::AddText);
        // Click 100 pt from the left and 100 pt from the top of page 2 as shown.
        let k = c.borrow().layout.sizes[1].0 / c.borrow().page_pts[1].0;
        w.invoke_page_drag(1, 100.0 * k, 100.0 * k, 100.0 * k, 100.0 * k);
        w.set_add_text_text("Sideways no more".into());
        w.invoke_add_text_ok();
        let ctl = c.borrow();
        let doc = ctl.doc.clone().unwrap();
        let chars = doc.lock().unwrap().chars(1).unwrap();
        let mine: Vec<_> = chars
            .iter()
            .filter(|ch| "Sidewaysnomr".contains(ch.ch))
            .collect();
        let r = mine
            .iter()
            .map(|ch| ch.rect)
            .reduce(|a, b| a.union(&b))
            .unwrap();
        let (vx, vy, vw, vh) = ctl.transforms[1].rect_to_view(r);
        assert!(vw > vh * 3.0, "upright: {vw} x {vh}");
        // PDFium reports looser boxes for rotated glyphs, so allow more room.
        assert!(
            (vx - 100.0).abs() < 4.0 && (vy - 100.0).abs() < 15.0,
            "at {vx},{vy}"
        );
    }

    #[test]
    fn a_protected_pdf_asks_for_its_password_and_stays_protected_when_saved() {
        let (w, c) = window();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.pdf");
        let plain = numbered_pdf(3).to_bytes().unwrap();
        std::fs::write(
            &path,
            pumapdf_redact::protect::encrypt(&plain, "tiger", "").unwrap(),
        )
        .unwrap();
        open_path(&c, path.clone());
        assert!(w.get_show_password());
        assert!(!w.get_doc_loaded());
        w.set_password_text("lion".into());
        w.invoke_password_ok();
        assert!(w.get_password_error().contains("not correct"));
        w.set_password_text("tiger".into());
        w.invoke_password_ok();
        assert!(!w.get_show_password());
        assert_eq!(w.get_page_count(), 3);
        // Edit and save: the file still needs the password.
        c.borrow_mut().remove_pages(&[0]).unwrap();
        w.invoke_save();
        assert!(!w.get_dirty());
        assert!(Document::open(&path).is_err(), "still protected");
        let reopened = Document::open_with_password(&path, Some("tiger")).unwrap();
        assert_eq!(page_numbers(&reopened), vec![2, 3]);
        // Forms and stamps work on the decrypted copy too.
        w.invoke_tool_changed(Tool::AddText);
        w.invoke_page_drag(0, 50.0, 50.0, 50.0, 50.0);
        w.set_add_text_text("note".into());
        w.invoke_add_text_ok();
        assert!(w.get_dirty());
    }

    #[test]
    fn about_and_license_dialogs_come_from_the_kit() {
        let (w, _c) = window();
        w.set_show_about(true);
        assert!(shown(&w, "Report issues on GitHub"));
        w.set_show_about(false);
        w.set_show_license(true);
        let email = "user@example.com";
        w.set_license_email(email.into());
        w.set_license_key(license_mgr::expected_key(email).to_lowercase().into());
        w.invoke_license_key_edited();
        assert!(w.get_license_valid());
    }
}
