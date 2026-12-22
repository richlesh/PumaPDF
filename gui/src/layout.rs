// SPDX-License-Identifier: AGPL-3.0-or-later
//! Continuous page layout: where each page sits in the scrolled view at a
//! given zoom, which pages are visible, and the zoom steps.

use std::ops::Range;

/// Logical pixels per PDF point at 100% zoom (96 DPI screens).
pub const PX_PER_PT: f32 = 96.0 / 72.0;
/// Space around and between pages, in logical pixels.
pub const PAD: f32 = 16.0;
pub const GAP: f32 = 16.0;
/// Thumbnail width in logical pixels.
pub const THUMB_WIDTH: f32 = 120.0;

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEPS: [f32; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 6.0, 8.0,
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// Top of each page.
    pub ys: Vec<f32>,
    /// Width and height of each page.
    pub sizes: Vec<(f32, f32)>,
    /// Content size, padding included.
    pub width: f32,
    pub height: f32,
}

/// Lay out pages (sizes in points) top to bottom at `zoom`.
pub fn layout(pages_pt: &[(f32, f32)], zoom: f32) -> Layout {
    let k = zoom * PX_PER_PT;
    let mut y = PAD;
    let mut out = Layout::default();
    let mut widest: f32 = 0.0;
    for &(w, h) in pages_pt {
        let (w, h) = ((w * k).round(), (h * k).round());
        out.ys.push(y);
        out.sizes.push((w, h));
        widest = widest.max(w);
        y += h + GAP;
    }
    out.width = widest + 2.0 * PAD;
    out.height = if pages_pt.is_empty() {
        0.0
    } else {
        y - GAP + PAD
    };
    out
}

impl Layout {
    /// Pages that overlap the band `[top, top + height)`.
    pub fn visible(&self, top: f32, height: f32) -> Range<usize> {
        let bottom = top + height;
        let first = self
            .ys
            .iter()
            .zip(&self.sizes)
            .position(|(&y, &(_, h))| y + h > top)
            .unwrap_or(self.ys.len());
        let end = self
            .ys
            .iter()
            .position(|&y| y >= bottom)
            .unwrap_or(self.ys.len());
        first..end.max(first)
    }

    /// The page shown as "current": the last page whose top is above a line
    /// a third of the way down the view.
    pub fn current(&self, top: f32, height: f32) -> usize {
        let line = top + height / 3.0;
        self.ys.iter().rposition(|&y| y <= line).unwrap_or(0)
    }

    /// Scroll offset that puts page `i` at the top of the view.
    pub fn top_of(&self, i: usize) -> f32 {
        self.ys.get(i).map_or(0.0, |y| y - PAD)
    }
}

/// The zoom that fits the widest page into `view_width`.
pub fn fit_width_zoom(pages_pt: &[(f32, f32)], view_width: f32) -> f32 {
    let widest = pages_pt.iter().map(|p| p.0).fold(0.0, f32::max);
    if widest <= 0.0 || view_width <= 2.0 * PAD {
        return 1.0;
    }
    ((view_width - 2.0 * PAD) / (widest * PX_PER_PT)).clamp(MIN_ZOOM, MAX_ZOOM)
}

pub fn zoom_in(zoom: f32) -> f32 {
    ZOOM_STEPS
        .iter()
        .copied()
        .find(|&z| z > zoom + 0.001)
        .unwrap_or(MAX_ZOOM)
}

pub fn zoom_out(zoom: f32) -> f32 {
    ZOOM_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&z| z < zoom - 0.001)
        .unwrap_or(ZOOM_STEPS[0])
}

/// Thumbnail size in logical pixels for a page in points.
pub fn thumb_size((w, h): (f32, f32)) -> (f32, f32) {
    if w <= 0.0 {
        return (THUMB_WIDTH, THUMB_WIDTH);
    }
    let height = (h * THUMB_WIDTH / w).min(THUMB_WIDTH * 2.0);
    (THUMB_WIDTH, height.round())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: (f32, f32) = (612.0, 792.0);

    #[test]
    fn pages_stack_with_padding_and_gaps() {
        let l = layout(&[LETTER, (792.0, 612.0)], 0.75);
        // 0.75 zoom * 96/72 = 1 px per point.
        assert_eq!(l.sizes, vec![(612.0, 792.0), (792.0, 612.0)]);
        assert_eq!(l.ys, vec![PAD, PAD + 792.0 + GAP]);
        assert_eq!(l.width, 792.0 + 2.0 * PAD);
        assert_eq!(l.height, PAD + 792.0 + GAP + 612.0 + PAD);
        assert_eq!(layout(&[], 1.0).height, 0.0);
    }

    #[test]
    fn visible_and_current_pages() {
        let l = layout(&[LETTER; 5], 0.75); // pages 792 tall, 808 apart
        assert_eq!(l.visible(0.0, 500.0), 0..1);
        assert_eq!(l.visible(700.0, 300.0), 0..2);
        assert_eq!(l.visible(10_000.0, 300.0), 5..5);
        assert_eq!(l.current(0.0, 600.0), 0);
        assert_eq!(l.current(700.0, 600.0), 1);
        assert_eq!(l.top_of(2), 2.0 * 808.0);
    }

    #[test]
    fn fit_width_and_zoom_steps() {
        let z = fit_width_zoom(&[LETTER], 612.0 * PX_PER_PT + 2.0 * PAD);
        assert!((z - 1.0).abs() < 1e-4);
        assert_eq!(zoom_in(1.0), 1.1);
        assert_eq!(zoom_in(1.05), 1.1);
        assert_eq!(zoom_out(1.0), 0.9);
        assert_eq!(zoom_in(8.0), 8.0);
        assert_eq!(zoom_out(0.25), 0.25);
    }

    #[test]
    fn thumbnails_keep_the_aspect_ratio() {
        assert_eq!(thumb_size(LETTER), (120.0, 155.0));
        assert_eq!(thumb_size((100.0, 1000.0)), (120.0, 240.0));
    }
}
