// SPDX-License-Identifier: AGPL-3.0-or-later
//! Page-range strings as users type them: one-based, comma separated, with
//! open ends allowed. `1-3,5,8-` on a 10-page document is pages 1, 2, 3, 5,
//! 8, 9 and 10. An empty string or `all` means every page.

/// A page-range string that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PageRangeError {
    #[error("\"{0}\" is not a page number or range")]
    Syntax(String),
    #[error("page {page} is out of range (the document has {count} pages)")]
    OutOfRange { page: usize, count: usize },
    #[error("the range {0} runs backwards")]
    Backwards(String),
}

/// Parse `spec` into zero-based page indices, in the order given.
/// Duplicates are kept, so `1,1` copies page 1 twice.
pub fn parse_page_ranges(spec: &str, count: usize) -> Result<Vec<usize>, PageRangeError> {
    let spec = spec.trim();
    if spec.is_empty() || spec.eq_ignore_ascii_case("all") {
        return Ok((0..count).collect());
    }
    let page = |s: &str, part: &str| -> Result<usize, PageRangeError> {
        let n: usize = s
            .trim()
            .parse()
            .map_err(|_| PageRangeError::Syntax(part.to_string()))?;
        if n == 0 || n > count {
            return Err(PageRangeError::OutOfRange { page: n, count });
        }
        Ok(n)
    };
    let mut out = Vec::new();
    for part in spec.split(',').map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let (first, last) = match part.split_once('-') {
            None => {
                let n = page(part, part)?;
                (n, n)
            }
            Some((a, b)) => {
                let a = if a.trim().is_empty() {
                    1
                } else {
                    page(a, part)?
                };
                let b = if b.trim().is_empty() {
                    count
                } else {
                    page(b, part)?
                };
                (a, b)
            }
        };
        if first > last {
            return Err(PageRangeError::Backwards(part.to_string()));
        }
        out.extend((first - 1)..last);
    }
    if out.is_empty() {
        return Err(PageRangeError::Syntax(spec.to_string()));
    }
    Ok(out)
}

/// Group `count` pages into consecutive chunks of `every` pages (the last
/// chunk may be shorter). `every` of 0 is treated as 1.
pub fn split_every(count: usize, every: usize) -> Vec<Vec<usize>> {
    let every = every.max(1);
    (0..count)
        .collect::<Vec<_>>()
        .chunks(every)
        .map(<[usize]>::to_vec)
        .collect()
}

/// Write zero-based indices back as a compact one-based range string.
pub fn format_page_ranges(pages: &[usize]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < pages.len() {
        let start = pages[i];
        let mut end = start;
        while i + 1 < pages.len() && pages[i + 1] == end + 1 {
            i += 1;
            end = pages[i];
        }
        parts.push(if start == end {
            format!("{}", start + 1)
        } else {
            format!("{}-{}", start + 1, end + 1)
        });
        i += 1;
    }
    parts.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_all_mean_every_page() {
        assert_eq!(parse_page_ranges("", 3).unwrap(), vec![0, 1, 2]);
        assert_eq!(parse_page_ranges(" All ", 2).unwrap(), vec![0, 1]);
    }

    #[test]
    fn single_pages_and_closed_and_open_ranges() {
        assert_eq!(
            parse_page_ranges("1-3, 5, 8-", 10).unwrap(),
            vec![0, 1, 2, 4, 7, 8, 9]
        );
        assert_eq!(parse_page_ranges("-2", 5).unwrap(), vec![0, 1]);
    }

    #[test]
    fn order_and_duplicates_are_kept() {
        assert_eq!(parse_page_ranges("3,1,1", 3).unwrap(), vec![2, 0, 0]);
    }

    #[test]
    fn bad_ranges_are_rejected() {
        assert_eq!(
            parse_page_ranges("0", 3),
            Err(PageRangeError::OutOfRange { page: 0, count: 3 })
        );
        assert_eq!(
            parse_page_ranges("4", 3),
            Err(PageRangeError::OutOfRange { page: 4, count: 3 })
        );
        assert_eq!(
            parse_page_ranges("3-1", 3),
            Err(PageRangeError::Backwards("3-1".into()))
        );
        assert_eq!(
            parse_page_ranges("x", 3),
            Err(PageRangeError::Syntax("x".into()))
        );
        assert!(parse_page_ranges(",", 3).is_err());
    }

    #[test]
    fn split_every_makes_chunks() {
        assert_eq!(split_every(5, 2), vec![vec![0, 1], vec![2, 3], vec![4]]);
        assert_eq!(split_every(2, 0), vec![vec![0], vec![1]]);
        assert!(split_every(0, 3).is_empty());
    }

    #[test]
    fn formatting_round_trips() {
        assert_eq!(format_page_ranges(&[0, 1, 2, 4, 7, 8]), "1-3,5,8-9");
        assert_eq!(format_page_ranges(&[]), "");
        let pages = parse_page_ranges("2,4-6", 6).unwrap();
        assert_eq!(format_page_ranges(&pages), "2,4-6");
    }
}
