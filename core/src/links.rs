// SPDX-License-Identifier: AGPL-3.0-or-later
//! Links on a page: web addresses and jumps to another page.

use crate::{Document, Rect, Result};

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web address (or other URI) to open.
    Uri(String),
    /// A page of the same document, zero-based.
    Page(usize),
}

/// A clickable area of a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageLink {
    /// The link's box in page space (points, origin bottom left).
    pub rect: Rect,
    pub target: LinkTarget,
}

impl Document {
    /// The links of `page` that lead somewhere this viewer can go: URIs and
    /// pages of this document. Links to other files, launch actions and
    /// scripts are left out.
    pub fn page_links(&self, page: usize) -> Result<Vec<PageLink>> {
        let p = self.page(page)?;
        let mut out = Vec::new();
        for link in p.links().iter() {
            let Ok(r) = link.rect() else { continue };
            let rect = Rect::new(
                r.left().value,
                r.bottom().value,
                r.right().value,
                r.top().value,
            );
            let mut target = None;
            if let Some(action) = link.action() {
                if let Some(uri) = action.as_uri_action() {
                    target = uri.uri().ok().map(LinkTarget::Uri);
                } else if let Some(local) = action.as_local_destination_action() {
                    target = local
                        .destination()
                        .ok()
                        .and_then(|d| d.page_index().ok())
                        .map(|i| LinkTarget::Page(i as usize));
                }
            } else if let Some(dest) = link.destination() {
                target = dest.page_index().ok().map(|i| LinkTarget::Page(i as usize));
            }
            if let Some(target) = target {
                out.push(PageLink { rect, target });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-page PDF: page 1 has a URI link and a link to page 2.
    fn linked_pdf() -> Vec<u8> {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [5 0 R 6 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>",
            "<< /Type /Annot /Subtype /Link /Rect [10 10 60 30] /Border [0 0 0] \
             /A << /S /URI /URI (https://example.com/x) >> >>",
            "<< /Type /Annot /Subtype /Link /Rect [10 50 60 70] /Border [0 0 0] \
             /Dest [4 0 R /Fit] >>",
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{}\nendobj\n", i + 1, o).bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        for o in offsets {
            pdf.extend(format!("{o:010} 00000 n \n").bytes());
        }
        pdf.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .bytes(),
        );
        pdf
    }

    #[test]
    fn uri_and_page_links_are_listed_with_their_boxes() {
        let doc = Document::from_bytes(linked_pdf(), None).unwrap();
        let links = doc.page_links(0).unwrap();
        assert_eq!(links.len(), 2, "{links:?}");
        let uri = links
            .iter()
            .find(|l| matches!(l.target, LinkTarget::Uri(_)))
            .unwrap();
        assert_eq!(uri.target, LinkTarget::Uri("https://example.com/x".into()));
        assert!(uri.rect.contains(30.0, 20.0) && !uri.rect.contains(30.0, 60.0));
        let page = links
            .iter()
            .find(|l| matches!(l.target, LinkTarget::Page(_)))
            .unwrap();
        assert_eq!(page.target, LinkTarget::Page(1));
        assert!(doc.page_links(1).unwrap().is_empty());
    }
}
