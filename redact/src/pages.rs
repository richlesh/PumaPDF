// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reordering pages. MuPDF moves the pages in the page tree itself, so
//! bookmarks, links and form fields keep pointing at their pages.

use crate::{Error, Result};
use mupdf::pdf::PdfDocument;

/// The page order after moving `pages` (zero-based, any order) together
/// into the gap before page `to` of the original order (`to == count` is
/// the end). Entry `i` is the original index of the page that ends up at `i`.
pub fn moved_order(count: usize, pages: &[usize], to: usize) -> Vec<usize> {
    let mut moving: Vec<usize> = pages.iter().copied().filter(|&p| p < count).collect();
    moving.sort_unstable();
    moving.dedup();
    let rest: Vec<usize> = (0..count)
        .filter(|p| moving.binary_search(p).is_err())
        .collect();
    let k = rest.iter().filter(|&&p| p < to).count();
    let mut order = rest[..k].to_vec();
    order.extend(&moving);
    order.extend(&rest[k..]);
    order
}

/// `pdf` with its pages put in `order` (see [`moved_order`]).
pub fn reorder(pdf: &[u8], order: &[usize]) -> Result<Vec<u8>> {
    let mut doc = PdfDocument::from_bytes(pdf)?;
    let count = doc.page_count()? as usize;
    let mut sorted = order.to_vec();
    sorted.sort_unstable();
    if sorted != (0..count).collect::<Vec<_>>() {
        return Err(Error::Verify(format!(
            "a page order must list each of the {count} pages once"
        )));
    }
    // `now[i]` is the original index of the page at `i`.
    let mut now: Vec<usize> = (0..count).collect();
    for (i, &want) in order.iter().enumerate() {
        let j = now.iter().position(|&p| p == want).expect("listed above");
        if j != i {
            doc.move_page(j, i)?;
            let p = now.remove(j);
            now.insert(i, p);
        }
    }
    let mut out = Vec::new();
    doc.write_to(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumapdf_core::document::testing::numbered_pdf;
    use pumapdf_core::Document;

    #[test]
    fn orders_follow_the_gap() {
        assert_eq!(moved_order(5, &[3], 1), [0, 3, 1, 2, 4]);
        assert_eq!(moved_order(5, &[0, 2], 5), [1, 3, 4, 0, 2]);
        assert_eq!(moved_order(5, &[4, 1], 0), [1, 4, 0, 2, 3]);
        assert_eq!(moved_order(3, &[1], 1), [0, 1, 2], "dropped where it was");
        assert_eq!(moved_order(3, &[1], 2), [0, 1, 2]);
    }

    #[test]
    fn pages_are_reordered() {
        let bytes = numbered_pdf(4).to_bytes().unwrap();
        let out = reorder(&bytes, &moved_order(4, &[0, 1], 4)).unwrap();
        let doc = Document::from_bytes(out, None).unwrap();
        let first: Vec<String> = (0..4)
            .map(|p| doc.page_text(p).unwrap().trim().to_string())
            .collect();
        assert_eq!(first, ["Page 3", "Page 4", "Page 1", "Page 2"]);
        assert!(reorder(&bytes, &[0, 0, 1, 2]).is_err());
    }
}
