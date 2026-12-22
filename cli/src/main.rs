// SPDX-License-Identifier: AGPL-3.0-or-later
//! `pumapdf`: PumaPDF's page tools from the command line.
//!
//! Page ranges are one-based and comma separated, such as `1-3,5,8-`.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use pumapdf_core::{pages, Document};
use pumapdf_redact::{Rect, RedactArea, RedactOptions};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "pumapdf", version, about = "PumaPDF page tools")]
struct Cli {
    /// Password for an encrypted PDF.
    #[arg(long, global = true)]
    password: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the page count and page sizes.
    Info { input: PathBuf },
    /// Render pages to PNG files.
    Png {
        input: PathBuf,
        /// Pages to render (default: all).
        #[arg(short, long, default_value = "all")]
        pages: String,
        /// Resolution in dots per inch.
        #[arg(short, long, default_value_t = 150.0)]
        dpi: f32,
        /// Output folder (default: next to the input).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Split into several PDFs, either every N pages or at given ranges.
    Split {
        input: PathBuf,
        /// Pages per output file.
        #[arg(short, long, conflicts_with = "ranges")]
        every: Option<usize>,
        /// One output file per range, separated by `;`, e.g. "1-3;4-9;10-".
        #[arg(short, long)]
        ranges: Option<String>,
        /// Output folder (default: next to the input).
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Copy pages, in the order given, into a new PDF.
    Extract {
        input: PathBuf,
        #[arg(short, long)]
        pages: String,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Remove pages and write the rest to a new PDF (or in place).
    Remove {
        input: PathBuf,
        #[arg(short, long)]
        pages: String,
        /// Output file (default: overwrite the input).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Remove text, images and vector art under areas, then check the result.
    ///
    /// Black bars are drawn over the areas. The output file is written only
    /// if verification passes.
    Redact {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Redact every occurrence of this text (repeatable).
        #[arg(long = "text", value_name = "STR")]
        texts: Vec<String>,
        /// Redact a box: `page:left,bottom,right,top` in points from the
        /// bottom left, page numbered from 1 (repeatable).
        #[arg(long = "area", value_name = "PAGE:L,B,R,T", value_parser = parse_area)]
        areas: Vec<RedactArea>,
        /// Keep document info, XMP, bookmarks, attachments and the like.
        #[arg(long)]
        keep_metadata: bool,
    },
}

/// `page:l,b,r,t` with a one-based page, as a zero-based [`RedactArea`].
fn parse_area(s: &str) -> Result<RedactArea, String> {
    let bad = || format!("expected page:left,bottom,right,top, got {s:?}");
    let (page, nums) = s.split_once(':').ok_or_else(bad)?;
    let page: usize = page.trim().parse().map_err(|_| bad())?;
    let n: Vec<f32> = nums
        .split(',')
        .map(|v| v.trim().parse::<f32>())
        .collect::<Result<_, _>>()
        .map_err(|_| bad())?;
    match (page, n.as_slice()) {
        (1.., &[l, b, r, t]) if n.iter().all(|v| v.is_finite()) => Ok(RedactArea {
            page: page - 1,
            rects: vec![Rect::new(l, b, r, t)],
        }),
        _ => Err(bad()),
    }
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "page".into())
}

fn out_dir(input: &Path, out: Option<PathBuf>) -> PathBuf {
    out.unwrap_or_else(|| {
        input
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    })
}

fn run(cli: Cli) -> Result<Vec<String>> {
    let open = |p: &Path| {
        Document::open_with_password(p, cli.password.as_deref())
            .with_context(|| format!("open {}", p.display()))
    };
    let mut lines = Vec::new();
    match cli.command {
        Command::Info { input } => {
            let doc = open(&input)?;
            lines.push(format!("Pages: {}", doc.page_count()));
            for i in 0..doc.page_count() {
                let (w, h) = doc.page_size(i)?;
                lines.push(format!(
                    "Page {}: {:.0} x {:.0} pt ({:.2} x {:.2} in)",
                    i + 1,
                    w,
                    h,
                    w / 72.0,
                    h / 72.0
                ));
            }
        }
        Command::Png {
            input,
            pages: spec,
            dpi,
            out,
        } => {
            let doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            let dir = out_dir(&input, out);
            for f in doc.export_png(&pages, dpi, &dir, &stem(&input))? {
                lines.push(f.display().to_string());
            }
        }
        Command::Split {
            input,
            every,
            ranges,
            out,
        } => {
            let doc = open(&input)?;
            let count = doc.page_count();
            let groups = match (every, ranges) {
                (_, Some(r)) => r
                    .split(';')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| pages::parse_page_ranges(s, count))
                    .collect::<Result<Vec<_>, _>>()?,
                (Some(n), None) => pages::split_every(count, n),
                (None, None) => pages::split_every(count, 1),
            };
            let dir = out_dir(&input, out);
            for f in doc.split(&groups, &dir, &stem(&input))? {
                lines.push(f.display().to_string());
            }
        }
        Command::Extract {
            input,
            pages: spec,
            output,
        } => {
            let doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            doc.extract_pages(&pages)?.save(&output)?;
            lines.push(output.display().to_string());
        }
        Command::Remove {
            input,
            pages: spec,
            output,
        } => {
            let mut doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            doc.remove_pages(&pages)?;
            let output = output.unwrap_or(input);
            doc.save(&output)?;
            lines.push(output.display().to_string());
        }
        Command::Redact {
            input,
            output,
            texts,
            areas,
            keep_metadata,
        } => {
            if texts.is_empty() && areas.is_empty() {
                anyhow::bail!("nothing to redact: give --text or --area");
            }
            let doc = open(&input)?;
            // An encrypted file is redacted from its decrypted copy.
            let bytes = if cli.password.is_some() {
                doc.to_bytes()?
            } else {
                std::fs::read(&input).with_context(|| format!("read {}", input.display()))?
            };
            let mut areas = areas;
            for text in &texts {
                let found = pumapdf_redact::find_text_areas(&doc, &[text])?;
                if found.is_empty() {
                    anyhow::bail!("the text {text:?} was not found, nothing was written");
                }
                areas.extend(found);
            }
            let options = RedactOptions {
                sanitize: !keep_metadata,
                texts: texts.clone(),
                ..Default::default()
            };
            let redacted = pumapdf_redact::redact_with_report(&bytes, &areas, &options)?;
            // Only the typed strings are searched for in the output. Text read
            // from --area boxes may be a common word that rightly appears
            // elsewhere; the character and render checks cover those boxes.
            let report = pumapdf_redact::verify(&redacted.bytes, &areas, &texts)?;
            report
                .ensure()
                .context("verification failed, nothing was written")?;
            let tmp = output.with_extension("pdf.pumapdf-tmp");
            std::fs::write(&tmp, &redacted.bytes)?;
            std::fs::rename(&tmp, &output).inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })?;
            let rects: usize = areas.iter().map(|a| a.rects.len()).sum();
            lines.push(output.display().to_string());
            lines.push(format!("Redacted {rects} area(s); verification passed"));
        }
    }
    Ok(lines)
}

fn main() {
    match run(Cli::parse()) {
        Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
        Err(e) => {
            eprintln!("pumapdf: {e:#}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumapdf_core::document::testing::{numbered_pdf, page_numbers};

    fn cli(args: &[&str]) -> Result<Vec<String>> {
        run(Cli::try_parse_from(
            std::iter::once("pumapdf").chain(args.iter().copied()),
        )?)
    }

    fn sample(dir: &Path, pages: usize) -> String {
        let path = dir.join("in.pdf");
        numbered_pdf(pages).save(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn info_lists_page_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let out = cli(&["info", &sample(dir.path(), 2)]).unwrap();
        assert_eq!(out[0], "Pages: 2");
        assert_eq!(out[1], "Page 1: 612 x 792 pt (8.50 x 11.00 in)");
    }

    #[test]
    fn png_defaults_to_the_input_folder() {
        let dir = tempfile::tempdir().unwrap();
        let out = cli(&["png", &sample(dir.path(), 3), "-p", "2-", "-d", "36"]).unwrap();
        assert_eq!(out.len(), 2);
        assert!(out[0].ends_with("in-p002.png"), "{}", out[0]);
    }

    #[test]
    fn split_by_ranges_and_every() {
        let dir = tempfile::tempdir().unwrap();
        let input = sample(dir.path(), 5);
        let out = cli(&["split", &input, "-r", "1-2;3-"]).unwrap();
        let parts: Vec<_> = out
            .iter()
            .map(|f| page_numbers(&Document::open(f).unwrap()))
            .collect();
        assert_eq!(parts, vec![vec![1, 2], vec![3, 4, 5]]);
        assert_eq!(cli(&["split", &input, "-e", "4"]).unwrap().len(), 2);
    }

    #[test]
    fn remove_in_place_and_extract() {
        let dir = tempfile::tempdir().unwrap();
        let input = sample(dir.path(), 4);
        cli(&["remove", &input, "-p", "1,3"]).unwrap();
        assert_eq!(page_numbers(&Document::open(&input).unwrap()), vec![2, 4]);
        let output = dir.path().join("x.pdf");
        cli(&[
            "extract",
            &input,
            "-p",
            "2,1",
            "-o",
            output.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(page_numbers(&Document::open(&output).unwrap()), vec![4, 2]);
    }

    fn secret_file(dir: &Path, metadata: bool) -> String {
        use pumapdf_redact::testing::*;
        let mut bytes = secret_line_pdf();
        if metadata {
            bytes = with_secret_metadata(&bytes);
        }
        let path = dir.join("secret.pdf");
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn redact_by_text_removes_it_and_keeps_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let input = secret_file(dir.path(), true);
        let out = dir.path().join("out.pdf");
        let lines = cli(&[
            "redact",
            &input,
            "-o",
            out.to_str().unwrap(),
            "--text",
            "123-45-6789",
        ])
        .unwrap();
        assert!(lines[1].contains("verification passed"), "{lines:?}");
        let text = Document::open(&out).unwrap().page_text(0).unwrap();
        assert!(!text.contains("123-45-6789") && text.contains("tomorrow please"));
    }

    #[test]
    fn redact_by_area_works_without_text() {
        let dir = tempfile::tempdir().unwrap();
        let input = secret_file(dir.path(), false);
        let out = dir.path().join("out.pdf");
        // The whole second line (baseline 650).
        cli(&[
            "redact",
            &input,
            "-o",
            out.to_str().unwrap(),
            "--area",
            "1:60,645,400,665",
        ])
        .unwrap();
        let text = Document::open(&out).unwrap().page_text(0).unwrap();
        assert!(!text.contains("Nothing") && text.contains("123-45-6789"));
    }

    #[test]
    fn a_failed_verification_leaves_no_output_file() {
        let dir = tempfile::tempdir().unwrap();
        let input = secret_file(dir.path(), true);
        let out = dir.path().join("out.pdf");
        // Keeping the metadata keeps the secret in the info dictionary.
        let err = cli(&[
            "redact",
            &input,
            "-o",
            out.to_str().unwrap(),
            "--text",
            "123-45-6789",
            "--keep-metadata",
        ])
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("verification failed"),
            "{err:#}"
        );
        assert!(!out.exists());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temp file"
        );
    }

    #[test]
    fn redact_needs_a_target_and_a_text_that_exists() {
        let dir = tempfile::tempdir().unwrap();
        let input = secret_file(dir.path(), false);
        let out = dir.path().join("out.pdf");
        let out = out.to_str().unwrap();
        assert!(cli(&["redact", &input, "-o", out]).is_err());
        let err = cli(&["redact", &input, "-o", out, "--text", "nope"]).unwrap_err();
        assert!(err.to_string().contains("not found"), "{err}");
        assert!(cli(&["redact", &input, "-o", out, "--area", "0:1,2,3,4"]).is_err());
        assert!(cli(&["redact", &input, "-o", out, "--area", "1:1,2,3"]).is_err());
        assert!(!Path::new(out).exists());
    }

    #[test]
    fn a_bad_range_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = cli(&["remove", &sample(dir.path(), 2), "-p", "5"]).unwrap_err();
        assert!(err.to_string().contains("out of range"), "{err}");
    }
}
