// SPDX-License-Identifier: AGPL-3.0-or-later
//! Background page rendering. One worker thread renders the pages the view
//! asks for, visible pages before thumbnails, and hands RGBA bitmaps back to
//! the UI thread, which polls [`Renderer::try_recv`] from a timer.

use pumapdf_core::Document;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

pub type SharedDoc = Arc<Mutex<Document>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Page,
    Thumb,
}

#[derive(Clone, Copy, Debug)]
pub struct Job {
    pub page: usize,
    /// Physical pixels per PDF point.
    pub scale: f32,
    pub kind: Kind,
}

pub struct Rendered {
    /// The document generation the job was queued for; stale results are
    /// dropped by the receiver.
    pub generation: u64,
    pub job: Job,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
struct Queue {
    doc: Option<SharedDoc>,
    generation: u64,
    pages: VecDeque<Job>,
    thumbs: VecDeque<Job>,
    quit: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

pub struct Renderer {
    shared: Arc<Shared>,
    results: Receiver<Rendered>,
}

impl Renderer {
    pub fn new() -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
        });
        let (tx, results) = channel();
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("pumapdf-render".into())
            .spawn(move || work(&worker, &tx))
            .expect("start the render thread");
        Self { shared, results }
    }

    /// Switch to a new document (or none) and drop every queued job.
    pub fn set_document(&self, doc: Option<SharedDoc>, generation: u64) {
        let mut q = self.shared.queue.lock().unwrap();
        q.doc = doc;
        q.generation = generation;
        q.pages.clear();
        q.thumbs.clear();
    }

    /// Replace the queued page jobs; they run before any thumbnail.
    pub fn set_page_jobs(&self, jobs: Vec<Job>) {
        let mut q = self.shared.queue.lock().unwrap();
        q.pages = jobs.into();
        self.shared.wake.notify_one();
    }

    /// Queue thumbnails behind the existing ones.
    pub fn push_thumbs(&self, jobs: Vec<Job>) {
        let mut q = self.shared.queue.lock().unwrap();
        q.thumbs.extend(jobs);
        self.shared.wake.notify_one();
    }

    pub fn try_recv(&self) -> Option<Rendered> {
        self.results.try_recv().ok()
    }

    /// Block until a result arrives (tests only).
    #[cfg(test)]
    pub fn recv_timeout(&self, d: std::time::Duration) -> Option<Rendered> {
        self.results.recv_timeout(d).ok()
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.shared.queue.lock().unwrap().quit = true;
        self.shared.wake.notify_one();
    }
}

fn work(shared: &Shared, tx: &Sender<Rendered>) {
    loop {
        let (doc, generation, job) = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if q.quit {
                    return;
                }
                if q.doc.is_some() {
                    if let Some(job) = q.pages.pop_front().or_else(|| q.thumbs.pop_front()) {
                        break (q.doc.clone().unwrap(), q.generation, job);
                    }
                }
                q = shared.wake.wait(q).unwrap();
            }
        };
        let image = {
            let doc = doc.lock().unwrap();
            doc.render(job.page, job.scale)
        };
        // A page removed since the job was queued fails here; the UI has
        // already moved to a new generation, so the error is dropped.
        if let Ok(img) = image {
            let msg = Rendered {
                generation,
                job,
                width: img.width(),
                height: img.height(),
                rgba: img.into_raw(),
            };
            if tx.send(msg).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumapdf_core::document::testing::numbered_pdf;
    use std::time::Duration;

    #[test]
    fn pages_render_before_thumbnails_and_carry_the_generation() {
        let r = Renderer::new();
        r.set_document(Some(Arc::new(Mutex::new(numbered_pdf(3)))), 7);
        r.push_thumbs(vec![Job {
            page: 0,
            scale: 0.1,
            kind: Kind::Thumb,
        }]);
        r.set_page_jobs(vec![Job {
            page: 2,
            scale: 0.5,
            kind: Kind::Page,
        }]);
        let mut got = Vec::new();
        while let Some(m) = r.recv_timeout(Duration::from_secs(10)) {
            assert_eq!(m.generation, 7);
            assert_eq!(m.rgba.len(), (m.width * m.height * 4) as usize);
            got.push((m.job.kind, m.job.page, m.width));
            if got.len() == 2 {
                break;
            }
        }
        assert_eq!(got.len(), 2);
        assert!(got.contains(&(Kind::Page, 2, 306)));
        assert!(got.contains(&(Kind::Thumb, 0, 61)));
    }

    #[test]
    fn switching_documents_drops_queued_jobs() {
        let r = Renderer::new();
        r.set_page_jobs(vec![Job {
            page: 0,
            scale: 1.0,
            kind: Kind::Page,
        }]);
        r.set_document(Some(Arc::new(Mutex::new(numbered_pdf(1)))), 1);
        assert!(r.recv_timeout(Duration::from_millis(300)).is_none());
    }
}
