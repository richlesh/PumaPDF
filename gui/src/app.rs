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
    Open,
    OpenPath(PathBuf),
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
}

type Shared = Rc<RefCell<Ctl>>;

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
        self.selection.clear();
        self.anchor = 0;
        self.current = 0;
        self.tools_reset();
        self.reload_pages();
        self.window().set_scroll_y(0.0);
        self.window().set_thumbs_scroll_y(0.0);
        self.refresh_view();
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
                }
            })
            .collect();
        self.thumbs.set_vec(thumbs);
        self.renderer.push_thumbs(thumb_jobs);
        self.current = self.current.min(self.page_count().saturating_sub(1));
        self.push_layout_to_window();
        self.update_title();
        self.tools.chars.clear();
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
        self.tools_reset();
        self.reload_pages();
        self.go_to_page(first.min(self.page_count().saturating_sub(1)));
        self.set_status(&format!(
            "Removed {} page{}",
            list.len(),
            if list.len() == 1 { "" } else { "s" }
        ));
        Ok(())
    }

    fn save_to(&mut self, path: PathBuf) -> bool {
        let Some(doc) = self.doc.clone() else {
            return false;
        };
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

fn pdf_dialog(start: Option<PathBuf>) -> rfd::FileDialog {
    let d = rfd::FileDialog::new().add_filter("PDF", &["pdf", "PDF"]);
    match start {
        Some(dir) => d.set_directory(dir),
        None => d,
    }
}

// ---- Actions that may show a native dialog -------------------------------
// Native dialogs run a nested event loop, so these never hold the controller
// borrowed while one is open.

fn open_with_dialog(c: &Shared) {
    if ask_unsaved(c, After::Open) {
        return;
    }
    let start = c.borrow().start_dir();
    if let Some(path) = pdf_dialog(start).pick_file() {
        open_path(c, path);
    }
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
        After::Open => open_with_dialog(c),
        After::OpenPath(p) => open_path(c, p),
        After::Close => c.borrow_mut().load(None, None),
        After::Quit => {
            let _ = slint::quit_event_loop();
        }
    }
}

fn save(c: &Shared) -> bool {
    let path = c.borrow().path.clone();
    match path {
        Some(p) => c.borrow_mut().save_to(p),
        None => save_as(c),
    }
}

fn save_as(c: &Shared) -> bool {
    let (start, name) = {
        let ctl = c.borrow();
        if ctl.doc.is_none() {
            return false;
        }
        (ctl.start_dir(), ctl.file_name())
    };
    match pdf_dialog(start).set_file_name(name).save_file() {
        Some(path) => c.borrow_mut().save_to(path),
        None => false,
    }
}

fn show_range_dialog(c: &Shared, op: RangeOp) {
    let ctl = c.borrow();
    if ctl.doc.is_none() {
        return;
    }
    let w = ctl.window();
    let current = (ctl.current + 1).to_string();
    let pages = match op {
        RangeOp::ExportPng => ctl.default_range(format!("1-{}", ctl.page_count())),
        _ => ctl.default_range(current),
    };
    w.set_range_pages(pages.into());
    w.set_range_extra(ctl.settings.png_dpi.to_string().into());
    w.set_range_error(SharedString::new());
    w.set_range_op(op);
}

fn range_ok(c: &Shared) {
    let w = c.borrow().window();
    let op = w.get_range_op();
    let count = c.borrow().page_count();
    let list = match pages::parse_page_ranges(&w.get_range_pages(), count) {
        Ok(l) => l,
        Err(e) => return w.set_range_error(e.to_string().into()),
    };
    match op {
        RangeOp::ExportPng => {
            let dpi: u32 = match w.get_range_extra().trim().parse() {
                Ok(d) if (18..=1200).contains(&d) => d,
                _ => {
                    return w.set_range_error(
                        "The resolution must be a whole number from 18 to 1200.".into(),
                    )
                }
            };
            w.set_range_op(RangeOp::None);
            let start = {
                let mut ctl = c.borrow_mut();
                ctl.settings.png_dpi = dpi;
                ctl.path
                    .as_ref()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
            };
            let mut dialog = rfd::FileDialog::new().set_title("Export PNG files to folder");
            if let Some(dir) = start {
                dialog = dialog.set_directory(dir);
            }
            let Some(dir) = dialog.pick_folder() else {
                return;
            };
            let ctl = c.borrow();
            let stem = ctl.stem();
            ctl.run_task("Exporting PNG files…", move |doc| {
                let files = doc.export_png(&list, dpi as f32, &dir, &stem)?;
                Ok(format!(
                    "Exported {} PNG file{} to {}",
                    files.len(),
                    plural(files.len()),
                    dir.display()
                ))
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
            let Some(path) = pdf_dialog(start).set_file_name(name).save_file() else {
                return;
            };
            c.borrow().run_task("Extracting pages…", move |doc| {
                doc.extract_pages(&list)?.save(&path)?;
                Ok(format!(
                    "Saved {} page{} to {}",
                    list.len(),
                    plural(list.len()),
                    path.display()
                ))
            });
        }
        RangeOp::None => {}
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
    let mut dialog = rfd::FileDialog::new().set_title("Save the parts to folder");
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    let Some(dir) = dialog.pick_folder() else {
        return;
    };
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
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// Runs on a timer: hands rendered pages and task results to the UI.
fn tick(c: &Shared) {
    #[cfg(target_os = "macos")]
    {
        crate::macos_menu::enforce_app_menu();
        if crate::macos_menu::take_about_requested() {
            if let Some(w) = c.try_borrow().ok().and_then(|ctl| ctl.w.upgrade()) {
                w.set_show_about(true);
            }
        }
        if crate::macos_menu::take_settings_requested() {
            if let Ok(ctl) = c.try_borrow() {
                open_settings(&ctl);
            }
        }
    }
    // A native dialog may be open with the controller borrowed.
    let Ok(mut ctl) = c.try_borrow_mut() else {
        return;
    };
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
                ctl.set_status("");
                ctl.show_message("The operation failed", &m);
            }
            TaskMsg::Redacted(path, bytes) => ctl.redacted(path, bytes),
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
    let px = settings.font_size_px(kit::sys_colors::system_font_size());
    w.set_base_font_size(px);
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
    }));
    w.set_marks(c.borrow().tools.marks.clone().into());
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
                $body
            });
        }};
    }
    on!(on_open_file, |c| open_with_dialog(c));
    on!(on_save, |c| {
        save(c);
    });
    on!(on_save_as, |c| {
        save_as(c);
    });
    on!(on_close_doc, |c| {
        if !ask_unsaved(c, After::Close) {
            c.borrow_mut().load(None, None);
        }
    });
    on!(on_quit, |c| {
        if !ask_unsaved(c, After::Quit) {
            let _ = slint::quit_event_loop();
        }
    });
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
    on!(on_unsaved_save, |c| {
        c.borrow().window().set_show_unsaved(false);
        if save(c) {
            if let Some(after) = c.borrow_mut().after_unsaved.take() {
                continue_after(c, after);
            }
        }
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
        let _ = ctl.settings.save();
        apply_appearance(&w, &ctl.settings);
        w.set_show_settings(false);
    });
    on!(on_settings_cancel, |c| {
        let ctl = c.borrow();
        let w = ctl.window();
        apply_appearance(&w, &ctl.settings);
        w.set_settings_theme_index(if ctl.settings.theme_is_dark() { 1 } else { 0 });
        w.set_settings_font_index(ctl.settings.font_size_index());
        ctl.show_ai_settings();
        w.set_show_settings(false);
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
        if ask_unsaved(&close_c, After::Quit) {
            slint::CloseRequestResponse::KeepWindowShown
        } else {
            slint::CloseRequestResponse::HideWindow
        }
    });
}

/// Callbacks of the page tools (see tools.rs).
fn wire_tools(w: &MainWindow, c: &Shared) {
    macro_rules! on {
        ($setter:ident, |$ctl:ident $(, $arg:ident)*| $body:expr) => {{
            let c = c.clone();
            w.$setter(move |$($arg),*| {
                let $ctl = &c;
                $body
            });
        }};
    }
    on!(on_edit, |c, op| {
        let ctl = c.borrow();
        let w = ctl.window();
        if op == 2 && !w.get_dialog_open() && !ctl.tools.selection_text.trim().is_empty() {
            match tools::copy_to_clipboard(&ctl.tools.selection_text) {
                Ok(()) => ctl.set_status("Copied the selected text"),
                Err(e) => ctl.show_message("Could not copy", &e),
            }
        } else {
            w.invoke_broadcast_edit(op);
        }
    });
    on!(on_tool_changed, |c, tool| c.borrow_mut().set_tool(tool));
    on!(on_page_drag, |c, page, x0, y0, x1, y1| c
        .borrow_mut()
        .page_drag(page.max(0) as usize, x0, y0, x1, y1));
    on!(on_find, |c, q| c.borrow_mut().find(&q));
    on!(on_find_step, |c, back| c.borrow_mut().find_step(back));
    on!(on_mark_selection, |c| c.borrow_mut().mark_selection());
    on!(on_mark_search_hits, |c| c.borrow_mut().mark_search_hits());
    on!(on_clear_marks, |c| c.borrow_mut().clear_redaction_marks());
    on!(on_show_redact, |c| {
        let ctl = c.borrow();
        if !ctl.tools.redact_marks.is_empty() {
            ctl.window().set_show_redact_dialog(true);
        }
    });
    on!(on_redact_ok, |c| {
        let (start, name) = {
            let ctl = c.borrow();
            ctl.window().set_show_redact_dialog(false);
            (ctl.start_dir(), format!("{} redacted.pdf", ctl.stem()))
        };
        if let Some(path) = pdf_dialog(start)
            .set_title("Save the redacted PDF as")
            .set_file_name(name)
            .save_file()
        {
            c.borrow().apply_redactions(path);
        }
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
        let picked = rfd::FileDialog::new()
            .set_title("Choose a scan or photo of your signature")
            .add_filter("Image", &["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"])
            .pick_file();
        if let Some(path) = picked {
            c.borrow_mut().import_signature(&path);
        }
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
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save the Markdown TextBundle as")
            .set_file_name(name);
        if let Some(dir) = start {
            dialog = dialog.set_directory(dir);
        }
        if let Some(mut path) = dialog.save_file() {
            if path.extension().map_or(true, |e| e != "textbundle") {
                path.set_extension("textbundle");
            }
            c.borrow().export_markdown(pages, path);
        }
    });
    on!(on_show_print, |c| c.borrow_mut().open_print());
    on!(on_print_ok, |c| c.borrow_mut().print_ok());
    on!(on_ai_region, |c, what| c.borrow().ai_region(what));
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

    let tick_timer = slint::Timer::default();
    let tc = c.clone();
    tick_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(16),
        move || tick(&tc),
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

    // A file named on the command line opens once the window has its size.
    if let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) {
        let oc = c.clone();
        slint::Timer::single_shot(Duration::from_millis(50), move || open_path(&oc, path));
    }

    w.run()?;
    let _ = c.borrow().settings.save();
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
        pump(&c, 3);
        let ctl = c.borrow();
        assert!(ctl.page_scale[0].is_some(), "the first page is rendered");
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
    fn png_export_rejects_a_bad_resolution() {
        let (w, _c, _dir, _) = with_doc(1);
        w.invoke_show_range_dialog(RangeOp::ExportPng);
        assert_eq!(w.get_range_pages(), "1-1");
        assert_eq!(w.get_range_extra(), "150");
        w.set_range_extra("5000".into());
        w.invoke_range_ok();
        assert!(w.get_range_error().contains("1200"));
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
            TaskMsg::Redacted(path, bytes) => c.borrow_mut().redacted(path, bytes),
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
            TaskMsg::Redacted(path, bytes) => c.borrow_mut().redacted(path, bytes),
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
