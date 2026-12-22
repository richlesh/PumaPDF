// SPDX-License-Identifier: AGPL-3.0-or-later
//! `pumapdf`: PumaPDF's page tools from the command line.
//!
//! Page ranges are one-based and comma separated, such as `1-3,5,8-`.

use anyhow::{Context, Result};
use clap::ValueEnum;
use clap::{Parser, Subcommand};
use pumapdf_ai::{AiClient, AiConfig};
use pumapdf_core::markdown::MarkdownOptions;
use pumapdf_core::print::{self, Duplex, PrintJob};
use pumapdf_core::{pages, textbundle, Document};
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
    /// Print the text of pages in reading order.
    Text {
        input: PathBuf,
        /// Pages to read (default: all).
        #[arg(short, long, default_value = "all")]
        pages: String,
    },
    /// Convert pages to Markdown in a .textbundle folder, or print it.
    Markdown {
        input: PathBuf,
        /// Pages to convert (default: all).
        #[arg(short, long, default_value = "all")]
        pages: String,
        /// The .textbundle folder to write (default: <name>.textbundle next
        /// to the input).
        #[arg(short, long, conflicts_with = "stdout")]
        out: Option<PathBuf>,
        /// Print the Markdown instead of writing a bundle (images are left out).
        #[arg(long)]
        stdout: bool,
        /// Replace an existing non-empty bundle.
        #[arg(long, conflicts_with = "stdout")]
        overwrite: bool,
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
    /// Send one short prompt to the AI service to check the setup.
    ///
    /// Reads PUMAPDF_AI_PROVIDER (openai, anthropic, ollama), PUMAPDF_AI_BASE_URL,
    /// PUMAPDF_AI_MODEL and the key from PUMAPDF_AI_KEY, OPENAI_API_KEY or ANTHROPIC_API_KEY.
    AiTest,
    /// List the printers, marking the default with `*`.
    Printers,
    /// Print a PDF.
    Print {
        input: PathBuf,
        /// Printer name (default: the system default printer).
        #[arg(short = 'P', long)]
        printer: Option<String>,
        /// Pages to print (default: all).
        #[arg(short, long, default_value = "all")]
        pages: String,
        /// Number of copies.
        #[arg(short = 'n', long, default_value_t = 1)]
        copies: u32,
        /// Print on both sides, flipping on the long or short edge.
        #[arg(long, value_enum)]
        duplex: Option<DuplexArg>,
        /// Print in grayscale.
        #[arg(long)]
        gray: bool,
        /// Print at actual size instead of scaling to the paper.
        #[arg(long)]
        actual_size: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum DuplexArg {
    Long,
    Short,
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
        Command::Text { input, pages: spec } => {
            let doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            let texts = pages
                .iter()
                .map(|&p| doc.plain_text(p))
                .collect::<Result<Vec<_>, _>>()?;
            lines.push(texts.join("\n\n"));
        }
        Command::Markdown {
            input,
            pages: spec,
            out,
            stdout,
            overwrite,
        } => {
            let doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            let md = doc.markdown(&pages, &MarkdownOptions { images: !stdout })?;
            if stdout {
                lines.push(md.text.trim_end().to_string());
            } else {
                let bundle = out.unwrap_or_else(|| {
                    out_dir(&input, None).join(format!("{}.textbundle", stem(&input)))
                });
                textbundle::write_textbundle(&bundle, &md, overwrite)?;
                lines.push(bundle.display().to_string());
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
        Command::Printers => {
            for p in print::list_printers()? {
                lines.push(format!(
                    "{} {}",
                    if p.is_default { "*" } else { " " },
                    p.name
                ));
            }
        }
        Command::Print {
            input,
            printer,
            pages: spec,
            copies,
            duplex,
            gray,
            actual_size,
        } => {
            let doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            let job = PrintJob {
                printer,
                copies,
                duplex: match duplex {
                    None => Duplex::Off,
                    Some(DuplexArg::Long) => Duplex::LongEdge,
                    Some(DuplexArg::Short) => Duplex::ShortEdge,
                },
                color: !gray,
                fit_to_page: !actual_size,
                title: input
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "PumaPDF".into()),
                pages,
            };
            print::print(&doc, &job)?;
            lines.push(format!(
                "Sent {} page(s) x {} copy to {}",
                if job.pages.is_empty() {
                    doc.page_count()
                } else {
                    job.pages.len()
                },
                job.copies,
                job.printer.as_deref().unwrap_or("the default printer")
            ));
        }
        Command::AiTest => {
            let cfg = AiConfig::from_env().map_err(anyhow::Error::msg)?;
            lines.push(format!(
                "Provider: {:?}, URL: {}, model: {}",
                cfg.provider,
                cfg.effective_base_url(),
                cfg.effective_model()
            ));
            let client = AiClient::new(cfg)?;
            let reply = client.chat(
                "You are a connectivity check. Answer in one short sentence.",
                "Reply with the single word: ready",
                &[],
            )?;
            lines.push(format!("Reply: {}", reply.trim()));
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

    fn report(dir: &Path) -> String {
        use pumapdf_core::document::testing::{pdf_with, Item};
        let path = dir.join("report.pdf");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([0, 0, 255, 255]),
        ));
        pdf_with(vec![vec![
            Item::text(72.0, 700.0, 24.0, "Title").bold(),
            Item::text(72.0, 660.0, 11.0, "Body text of the report here."),
            Item::Image {
                x: 72.0,
                y: 500.0,
                w: 50.0,
                h: 50.0,
                image,
            },
        ]])
        .save(&path)
        .unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn text_prints_lines_in_reading_order() {
        let dir = tempfile::tempdir().unwrap();
        let out = cli(&["text", &report(dir.path()), "-p", "1"]).unwrap();
        assert_eq!(out, vec!["Title\nBody text of the report here."]);
        assert!(cli(&["text", &report(dir.path()), "-p", "2"]).is_err());
    }

    #[test]
    fn markdown_writes_a_bundle_next_to_the_input_and_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let input = report(dir.path());
        let out = cli(&["markdown", &input]).unwrap();
        let bundle = dir.path().join("report.textbundle");
        assert_eq!(out, vec![bundle.display().to_string()]);
        assert_eq!(
            std::fs::read_to_string(bundle.join("text.md")).unwrap(),
            "# Title\n\nBody text of the report here.\n\n![](assets/page1-img1.png)\n"
        );
        assert!(bundle.join("assets/page1-img1.png").is_file());
        assert!(bundle.join("info.json").is_file());
        let err = cli(&["markdown", &input]).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        cli(&["markdown", &input, "--overwrite"]).unwrap();
        let custom = dir.path().join("x.textbundle");
        cli(&["markdown", &input, "-o", custom.to_str().unwrap()]).unwrap();
        assert!(custom.join("text.md").is_file());
    }

    #[test]
    fn markdown_to_stdout_has_no_image_links() {
        let dir = tempfile::tempdir().unwrap();
        let out = cli(&["markdown", &report(dir.path()), "--stdout"]).unwrap();
        assert_eq!(out, vec!["# Title\n\nBody text of the report here."]);
        assert!(!dir.path().join("report.textbundle").exists());
        assert!(cli(&["markdown", &report(dir.path()), "--stdout", "--overwrite"]).is_err());
    }

    #[test]
    fn print_checks_its_arguments_before_sending_anything() {
        let dir = tempfile::tempdir().unwrap();
        let input = sample(dir.path(), 2);
        let err = cli(&["print", &input, "-p", "9"]).unwrap_err();
        assert!(err.to_string().contains("out of range"), "{err}");
        let err = cli(&["print", &input, "-n", "0"]).unwrap_err();
        assert!(err.to_string().contains("copies"), "{err}");
        assert!(cli(&["print", &input, "--duplex", "sideways"]).is_err());
    }

    #[test]
    fn ai_test_parses() {
        assert!(Cli::try_parse_from(["pumapdf", "ai-test"]).is_ok());
    }

    #[test]
    fn a_bad_range_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = cli(&["remove", &sample(dir.path(), 2), "-p", "5"]).unwrap_err();
        assert!(err.to_string().contains("out of range"), "{err}");
    }
}
