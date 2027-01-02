// SPDX-License-Identifier: AGPL-3.0-or-later
//! Files dropped on a window from the desktop: PDFs and images go into the
//! document where the line between thumbnails shows; on an empty window a
//! single PDF is opened.
//!
//! winit reports the dragged files but not where the pointer is while it
//! drags, so the pointer is read from the system each tick (macOS and
//! Windows). Elsewhere the files go after the selected pages, or at the end.

use super::*;
use pumapdf_redact::images;

/// What winit told the window about a drag from the desktop.
pub(super) enum DropEvent {
    Hovered(PathBuf),
    Cancelled,
    Dropped(PathBuf),
}

/// Drag-and-drop state of one window.
#[derive(Default)]
pub(super) struct DropState {
    /// Filled by the winit event hook, drained by the tick.
    pub queue: Rc<RefCell<Vec<DropEvent>>>,
    /// Files over the window now.
    pub hovering: Vec<PathBuf>,
    /// Files dropped since the last tick.
    pub dropped: Vec<PathBuf>,
    /// Where they would go: before this page (`page_count()` is the end).
    pub at: Option<usize>,
    /// Where dragged thumbnails would go, while reordering.
    pub reorder_at: Option<usize>,
}

/// Space above the first thumbnail and between thumbnails (app.slint).
const PAD: f32 = 10.0;
/// A thumbnail's height above its image: the page number and margins.
const LABEL: f32 = 26.0;

/// Whether `path` is a file the thumbnails take.
pub(super) fn accepted(path: &Path) -> bool {
    is_pdf(path) || images::is_image(path)
}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Hook the window's winit events, so drags reach `queue`.
pub(super) fn watch(w: &MainWindow, queue: Rc<RefCell<Vec<DropEvent>>>) {
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    w.window().on_winit_window_event(move |_, event| {
        let ev = match event {
            WindowEvent::HoveredFile(p) => Some(DropEvent::Hovered(p.clone())),
            WindowEvent::HoveredFileCancelled => Some(DropEvent::Cancelled),
            WindowEvent::DroppedFile(p) => Some(DropEvent::Dropped(p.clone())),
            _ => None,
        };
        if let Some(ev) = ev {
            queue.borrow_mut().push(ev);
        }
        EventResult::Propagate
    });
}

impl Ctl {
    /// Each tick: follow the drag and insert what was dropped.
    pub(super) fn drop_tick(&mut self) {
        let events: Vec<DropEvent> = self.drops.queue.borrow_mut().drain(..).collect();
        for ev in events {
            match ev {
                DropEvent::Hovered(p) => self.drops.hovering.push(p),
                DropEvent::Cancelled => self.drops.hovering.clear(),
                DropEvent::Dropped(p) => {
                    self.drops.hovering.clear();
                    self.drops.dropped.push(p);
                }
            }
        }
        if !self.drops.hovering.is_empty() {
            let pointer = pointer_in_window(&self.window());
            self.drop_hover(pointer);
        } else if !self.drops.dropped.is_empty() {
            let files = std::mem::take(&mut self.drops.dropped);
            let at = self.drops.at.take();
            self.show_drop_line(None);
            self.window().set_drag_hover(false);
            self.drop_files(at, files);
        } else if self.drops.at.is_some() || self.window().get_drag_hover() {
            self.drops.at = None;
            self.show_drop_line(None);
            self.window().set_drag_hover(false);
        }
    }

    /// The pointer is at `pointer` (window coordinates, if known) with files.
    pub(super) fn drop_hover(&mut self, pointer: Option<(f32, f32)>) {
        let w = self.window();
        w.set_drag_hover(true);
        if self.doc.is_none() {
            self.drops.at = None;
            return self.show_drop_line(None);
        }
        let at = match pointer {
            Some((x, y)) => {
                let (px, py) = (w.get_thumbs_panel_x(), w.get_thumbs_panel_y());
                let (pw, ph) = (w.get_thumbs_panel_width(), w.get_thumbs_panel_height());
                let inside = x >= px && x <= px + pw && y >= py && y <= py + ph;
                inside.then(|| self.drop_index(y - py))
            }
            // No pointer position: after the selected pages, else the end.
            None => Some(self.selection.last().map_or(self.page_count(), |&p| p + 1)),
        };
        self.drops.at = at;
        self.show_drop_line(at);
    }

    /// A thumbnail is dragged; the pointer is at `y` (window coordinates).
    pub(super) fn thumb_drag(&mut self, y: f32) {
        if self.selection.is_empty() {
            return;
        }
        let w = self.window();
        let at = self.drop_index(y - w.get_thumbs_panel_y());
        self.drops.reorder_at = Some(at);
        self.show_drop_line(Some(at));
    }

    /// The dragged thumbnails were let go: move the selected pages to the gap.
    pub(super) fn thumb_drop(&mut self) {
        self.show_drop_line(None);
        let Some(at) = self.drops.reorder_at.take() else {
            return;
        };
        let pages: Vec<usize> = self.selection.iter().copied().collect();
        self.move_pages(&pages, at);
    }

    /// Move `pages` together into the gap before page `at`, as one undo step.
    pub(super) fn move_pages(&mut self, pages: &[usize], at: usize) {
        let Some(doc) = self.doc.clone() else { return };
        let count = self.page_count();
        let order = pumapdf_redact::pages::moved_order(count, pages, at);
        if order.iter().enumerate().all(|(i, &p)| i == p) {
            return; // dropped where they were
        }
        let result = doc
            .lock()
            .unwrap()
            .to_bytes()
            .map_err(|e| e.to_string())
            .and_then(|b| pumapdf_redact::pages::reorder(&b, &order).map_err(|e| e.to_string()))
            .and_then(|b| Document::from_bytes(b, None).map_err(|e| e.to_string()));
        let moved = match result {
            Ok(d) => d,
            Err(e) => return self.show_message("Could not move the pages", &e),
        };
        *doc.lock().unwrap() = moved;
        // Old page index -> new one, for the marks and the selection.
        let mut new_of = vec![0; count];
        for (new, &old) in order.iter().enumerate() {
            new_of[old] = new;
        }
        for (p, _) in self.tools.redact_marks.iter_mut() {
            if let Some(&n) = new_of.get(*p) {
                *p = n;
            }
        }
        self.selection = pages
            .iter()
            .filter_map(|&p| new_of.get(p).copied())
            .collect();
        self.dirty = true;
        self.tools.object = None;
        self.tools.region = None;
        self.tools.selection_rects.clear();
        self.tools.selection_text.clear();
        self.tools.chars.clear();
        self.tools.hits.clear();
        self.snapshot();
        self.reload_pages();
        self.selection_changed();
        self.sync_tool_flags();
        self.rebuild_marks();
        self.update_title();
        if let Some(&first) = self.selection.first() {
            self.go_to_page(first);
        }
        let n = pages.len();
        self.set_status(&format!(
            "Moved {n} page{}. Save to keep the new order.",
            if n == 1 { "" } else { "s" }
        ));
    }

    /// The gap (page index to insert before) nearest to `y`, measured from
    /// the top of the thumbnail column.
    fn drop_index(&self, y: f32) -> usize {
        let y = y - self.window().get_thumbs_scroll_y();
        let mut top = PAD;
        for i in 0..self.thumbs.row_count() {
            let Some(t) = self.thumbs.row_data(i).filter(|t| !t.hidden) else {
                continue;
            };
            let h = t.height + LABEL;
            if y < top + h / 2.0 {
                return i;
            }
            top += h + PAD;
        }
        self.thumbs.row_count()
    }

    /// Draw the drop line before thumbnail `at`, or hide it.
    fn show_drop_line(&self, at: Option<usize>) {
        let w = self.window();
        let Some(at) = at else {
            return w.set_drop_line_y(-1.0);
        };
        let mut top = PAD;
        for i in 0..at.min(self.thumbs.row_count()) {
            if let Some(t) = self.thumbs.row_data(i).filter(|t| !t.hidden) {
                top += t.height + LABEL + PAD;
            }
        }
        // In the gap above the thumbnail, moved with the scrolling.
        let y = (top - PAD / 2.0 + w.get_thumbs_scroll_y()).max(2.0);
        w.set_drop_line_y(y);
    }

    /// Files were dropped; `at` is the gap they go in, if over the column.
    pub(super) fn drop_files(&mut self, at: Option<usize>, files: Vec<PathBuf>) {
        let (ok, skipped): (Vec<PathBuf>, Vec<PathBuf>) =
            files.into_iter().partition(|p| accepted(p));
        if !skipped.is_empty() {
            self.set_status("Only PDF, PNG, JPEG, TIFF, HEIC and JPEG 2000 files can be added.");
        }
        if ok.is_empty() {
            return;
        }
        if self.doc.is_none() {
            // An empty window: open a single PDF, or start a new document.
            if let [one] = ok.as_slice() {
                if is_pdf(one) {
                    return self.open_dropped(one.clone());
                }
            }
            self.new_document();
            return self.insert_files(0, &ok);
        }
        match at {
            Some(at) => self.insert_files(at, &ok),
            None => self.set_status("Drop on the page thumbnails to add the pages there."),
        }
    }

    fn open_dropped(&mut self, path: PathBuf) {
        match Document::open(&path) {
            Ok(doc) => {
                self.remember_dir(&path);
                self.load(Some(doc), Some(path));
            }
            Err(e) => self.show_message("Could not open the dropped file", &e.to_string()),
        }
    }

    /// A new document with no pages in this window.
    pub(super) fn new_document(&mut self) {
        match Document::new_empty() {
            Ok(doc) => {
                self.load(Some(doc), None);
                self.dirty = false;
                self.update_title();
                self.set_status(
                    "New document. Drop PDFs or images on the thumbnail column to add pages.",
                );
            }
            Err(e) => self.show_message("Could not create a document", &e.to_string()),
        }
    }

    /// Insert `files` before page `at`, in order, as one undo step.
    pub(super) fn insert_files(&mut self, at: usize, files: &[PathBuf]) {
        let Some(doc) = self.doc.clone() else { return };
        let start = at.min(self.page_count());
        let mut at = start;
        let mut errors = Vec::new();
        {
            let mut d = doc.lock().unwrap();
            for path in files {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let result = if is_pdf(path) {
                    Document::open(path)
                        .and_then(|other| d.insert_document(at, &other))
                        .map_err(|e| e.to_string())
                } else {
                    images::decode(path)
                        .map_err(|e| e.to_string())
                        .and_then(|img| {
                            let size = page_size_for(&img);
                            d.insert_image_page(
                                at,
                                &image::DynamicImage::ImageRgba8(img.image),
                                size,
                            )
                            .map(|()| 1)
                            .map_err(|e| e.to_string())
                        })
                };
                match result {
                    Ok(n) => at += n,
                    Err(e) => errors.push(format!("{name}: {e}")),
                }
            }
        }
        let added = at - start;
        if added > 0 {
            // Marks on later pages move down with them.
            for (p, _) in self.tools.redact_marks.iter_mut() {
                if *p >= start {
                    *p += added;
                }
            }
            self.dirty = true;
            self.tools.object = None;
            self.tools.region = None;
            self.tools.selection_rects.clear();
            self.tools.selection_text.clear();
            self.tools.chars.clear();
            self.selection = (start..at).collect();
            self.snapshot();
            self.reload_pages();
            self.selection_changed();
            self.sync_tool_flags();
            self.rebuild_marks();
            self.update_title();
            self.go_to_page(start);
            self.set_status(&format!(
                "Added {added} page{} before page {}. Save to keep them.",
                if added == 1 { "" } else { "s" },
                start + 1
            ));
        }
        if !errors.is_empty() {
            self.show_message("Some files could not be added", &errors.join("\n"));
        }
    }
}

/// The page for an image: its own size when the file gives a resolution
/// that makes a sensible page, else fitted to Letter in its orientation.
fn page_size_for(img: &images::Decoded) -> (f32, f32) {
    let (w, h) = img.image.dimensions();
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    if let Some((xd, yd)) = img.dpi.filter(|&(x, y)| x >= 50.0 && y >= 50.0) {
        let size = (w * 72.0 / xd, h * 72.0 / yd);
        if size.0 >= 72.0 && size.1 >= 72.0 && size.0 <= 1440.0 && size.1 <= 1440.0 {
            return size;
        }
    }
    let (long, short) = (792.0, 612.0);
    let k = if w >= h {
        (long / w).min(short / h)
    } else {
        (short / w).min(long / h)
    };
    (w * k, h * k)
}

/// The pointer in window coordinates (logical pixels), read from the system.
#[cfg(target_os = "macos")]
fn pointer_in_window(w: &MainWindow) -> Option<(f32, f32)> {
    use objc2_app_kit::{NSEvent, NSScreen};
    use objc2_foundation::MainThreadMarker;
    use slint::winit_030::WinitWindowAccessor;
    let mtm = MainThreadMarker::new()?;
    // Screen points, origin at the bottom left of the main screen.
    let mouse = unsafe { NSEvent::mouseLocation() };
    let screen_h = unsafe { NSScreen::screens(mtm).firstObject() }?
        .frame()
        .size
        .height;
    let scale = w.window().scale_factor() as f64;
    let inner = w
        .window()
        .with_winit_window(|ww| ww.inner_position().ok())??;
    let x = mouse.x - inner.x as f64 / scale;
    let y = (screen_h - mouse.y) - inner.y as f64 / scale;
    Some((x as f32, y as f32))
}

#[cfg(target_os = "windows")]
fn pointer_in_window(w: &MainWindow) -> Option<(f32, f32)> {
    use slint::winit_030::WinitWindowAccessor;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return None;
    }
    let inner = w
        .window()
        .with_winit_window(|ww| ww.inner_position().ok())??;
    let scale = w.window().scale_factor();
    Some((
        (p.x - inner.x) as f32 / scale,
        (p.y - inner.y) as f32 / scale,
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn pointer_in_window(_w: &MainWindow) -> Option<(f32, f32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_pages_use_the_resolution_or_fit_letter() {
        let img = |w, h, dpi| images::Decoded {
            image: image::RgbaImage::new(w, h),
            dpi,
        };
        // A 300 dpi letter scan keeps its size.
        let (w, h) = page_size_for(&img(2550, 3300, Some((300.0, 300.0))));
        assert!(
            (w - 612.0).abs() < 0.5 && (h - 792.0).abs() < 0.5,
            "{w} x {h}"
        );
        // A phone photo at 72 dpi would be huge: fitted to landscape Letter.
        let (w, h) = page_size_for(&img(4032, 3024, Some((72.0, 72.0))));
        assert!((w - 792.0).abs() < 0.5 && h <= 612.0, "{w} x {h}");
        // No resolution, portrait.
        let (w, h) = page_size_for(&img(1000, 2000, None));
        assert!((h - 792.0).abs() < 0.5 && w <= 612.0, "{w} x {h}");
    }
}
