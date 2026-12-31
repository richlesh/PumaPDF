// SPDX-License-Identifier: AGPL-3.0-or-later
//! Merge several documents into one, and put pages in a new order.

use crate::{pages, Document, Result};

/// Why a page order could not be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrderError {
    #[error(
        "page {0} is listed twice; a new order uses each page once (use `extract` to copy pages)"
    )]
    Duplicate(usize),
    #[error("page {0} is missing from the new order (end the list with `rest` to keep the other pages in place)")]
    Missing(usize),
}

/// Read a new page order for a document of `count` pages. `spec` is a
/// page-range list such as `3,1,2` or `4-6,1-3`, or `reverse`. The word `rest`
/// stands for every page not named, in their original order, so `3,rest` moves
/// page 3 to the front. Each page must appear exactly once. The result holds
/// zero-based indices.
pub fn parse_order(spec: &str, count: usize) -> Result<Vec<usize>> {
    let spec = spec.trim();
    if spec.eq_ignore_ascii_case("reverse") || spec.eq_ignore_ascii_case("rev") {
        return Ok((0..count).rev().collect());
    }
    let mut named = vec![false; count];
    let mut out = Vec::with_capacity(count);
    let mut rest_at = None;
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if part.eq_ignore_ascii_case("rest") {
            if rest_at.is_some() {
                return Err(pages::PageRangeError::Syntax(part.to_string()).into());
            }
            rest_at = Some(out.len());
            continue;
        }
        for p in pages::parse_page_ranges(part, count)? {
            if std::mem::replace(&mut named[p], true) {
                return Err(OrderError::Duplicate(p + 1).into());
            }
            out.push(p);
        }
    }
    if out.is_empty() && rest_at.is_none() {
        return Err(pages::PageRangeError::Syntax(spec.to_string()).into());
    }
    let rest: Vec<usize> = (0..count).filter(|&p| !named[p]).collect();
    match rest_at {
        Some(at) => {
            out.splice(at..at, rest);
        }
        None => {
            if let Some(&p) = rest.first() {
                return Err(OrderError::Missing(p + 1).into());
            }
        }
    }
    Ok(out)
}

impl Document {
    /// A new document holding every page of each of `docs`, in order.
    /// Bookmarks and document properties of the inputs are not carried over.
    pub fn merge(docs: &[&Document]) -> Result<Document> {
        let mut out = Document::new_empty()?;
        for d in docs {
            let at = out.page_count();
            out.insert_document(at, d)?;
        }
        Ok(out)
    }

    /// A copy of the document with its pages in `order` (zero-based, a
    /// permutation of all pages; see [`parse_order`]).
    pub fn reordered(&self, order: &[usize]) -> Result<Document> {
        let count = self.page_count();
        let mut seen = vec![false; count];
        for &p in order {
            self.check_page(p)?;
            if std::mem::replace(&mut seen[p], true) {
                return Err(OrderError::Duplicate(p + 1).into());
            }
        }
        if let Some(p) = seen.iter().position(|s| !s) {
            return Err(OrderError::Missing(p + 1).into());
        }
        self.extract_pages(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::testing::{numbered_pdf, page_numbers};

    #[test]
    fn orders_are_parsed() {
        assert_eq!(parse_order("3,1,2", 3).unwrap(), vec![2, 0, 1]);
        assert_eq!(parse_order("reverse", 4).unwrap(), vec![3, 2, 1, 0]);
        assert_eq!(parse_order("4-5,1-3", 5).unwrap(), vec![3, 4, 0, 1, 2]);
        assert_eq!(parse_order("3,rest", 4).unwrap(), vec![2, 0, 1, 3]);
        assert_eq!(parse_order("1,rest,2", 4).unwrap(), vec![0, 2, 3, 1]);
    }

    #[test]
    fn bad_orders_are_refused() {
        assert!(matches!(
            parse_order("1,1,2", 3),
            Err(crate::Error::Order(OrderError::Duplicate(1)))
        ));
        assert!(matches!(
            parse_order("1,3", 3),
            Err(crate::Error::Order(OrderError::Missing(2)))
        ));
        assert!(parse_order("1,4", 3).is_err());
        assert!(parse_order("", 3).is_err());
        assert!(parse_order("rest,rest", 3).is_err());
    }

    #[test]
    fn merging_appends_in_order() {
        let (a, b) = (numbered_pdf(2), numbered_pdf(3));
        let merged = Document::merge(&[&a, &b, &a]).unwrap();
        assert_eq!(page_numbers(&merged), vec![1, 2, 1, 2, 3, 1, 2]);
        assert_eq!(Document::merge(&[]).unwrap().page_count(), 0);
    }

    #[test]
    fn reordering_permutes_pages() {
        let d = numbered_pdf(4);
        let r = d.reordered(&parse_order("4,rest", 4).unwrap()).unwrap();
        assert_eq!(page_numbers(&r), vec![4, 1, 2, 3]);
        assert!(d.reordered(&[0, 1, 2]).is_err());
        assert!(d.reordered(&[0, 0, 1, 2]).is_err());
        assert!(d.reordered(&[0, 1, 2, 9]).is_err());
    }
}
