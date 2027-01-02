// SPDX-License-Identifier: AGPL-3.0-or-later
//! `pumapdf`: PumaPDF's page tools from the command line.
//!
//! Page ranges are one-based and comma separated, such as `1-3,5,8-`.

mod jobs;
mod ops;

use anyhow::{Context, Result};
use clap::ValueEnum;
use clap::{Parser, Subcommand};
use pumapdf_ai::{AiClient, AiConfig};
use pumapdf_core::markdown::MarkdownOptions;
use pumapdf_core::print::{self, Duplex, PrintJob};
use pumapdf_core::{pages, textbundle, Document, FieldValue, FormField, Rect, TextStyle};
use pumapdf_redact::{RedactArea, RedactOptions};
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
        /// Do not detect tables; their text stays as paragraphs.
        #[arg(long)]
        no_tables: bool,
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
    /// Join PDFs into one, in the order given. Inputs may be files, folders or globs.
    Merge {
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        #[arg(short, long)]
        output: PathBuf,
        /// Replace the output if it exists.
        #[arg(long)]
        overwrite: bool,
    },
    /// Write a PDF with its pages in a new order.
    ///
    /// ORDER is `reverse` or a page list that uses every page once, such as
    /// `3,1,2` or `4-6,1-3`; `rest` stands for the pages not named.
    Reorder {
        input: PathBuf,
        #[arg(long)]
        order: String,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        overwrite: bool,
    },
    /// Compare two PDFs: a text diff for each page, and with --visual a
    /// pixel diff of the rendered pages. Exit code 4 when they differ.
    Compare {
        a: PathBuf,
        b: PathBuf,
        /// Also render both documents and compare the pixels.
        #[arg(long)]
        visual: bool,
        /// Resolution of the visual comparison.
        #[arg(long, default_value_t = 72.0)]
        dpi: f32,
        /// A pixel differs when a color channel differs by more than this (0-255).
        #[arg(long, default_value_t = 16)]
        threshold: u8,
        /// Print the report as JSON.
        #[arg(long)]
        json: bool,
        /// Write the report to this file instead of printing it.
        #[arg(long)]
        report: Option<PathBuf>,
        /// Folder for a picture of every visually different page (needs --visual).
        #[arg(long, requires = "visual")]
        diff_dir: Option<PathBuf>,
    },
    /// Run merge, split, reorder, ocr or compare on many files at once.
    ///
    /// Exit codes: 0 ok, 1 error before any job ran, 2 bad command line,
    /// 3 one or more jobs failed, 4 compare found differences.
    Batch {
        #[command(subcommand)]
        op: ops::BatchOp,
    },
    /// Send one short prompt to the AI service to check the setup.
    ///
    /// Reads PUMAPDF_AI_PROVIDER (openai, anthropic, ollama, kiro), PUMAPDF_AI_BASE_URL,
    /// PUMAPDF_AI_MODEL and the key from PUMAPDF_AI_KEY, OPENAI_API_KEY, ANTHROPIC_API_KEY or KIRO_API_KEY.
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
    /// List the form fields: page, kind, name, value, options.
    Fields {
        input: PathBuf,
        /// Print JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Fill form fields with NAME=VALUE pairs and write a new PDF.
    ///
    /// Checkboxes take yes/no, true/false, on/off or 1/0. Choice fields take
    /// an option text and radio groups an export value (see `fields`).
    Fill {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Draw the values into the pages and remove the fields.
        #[arg(long)]
        flatten: bool,
        /// NAME=VALUE pairs.
        #[arg(value_name = "NAME=VALUE")]
        values: Vec<String>,
    },
    /// Draw text on a page; \n in --text starts a new line.
    AddText {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Page number (one-based).
        #[arg(long)]
        page: usize,
        /// Points from the left edge to the start of the first line.
        #[arg(long)]
        x: f32,
        /// Points from the bottom edge to the first baseline.
        #[arg(long)]
        y: f32,
        #[arg(long, default_value_t = 12.0)]
        size: f32,
        #[arg(long)]
        text: String,
        /// helvetica, times or courier (with -bold, -italic, -bolditalic), or a .ttf path.
        #[arg(long, default_value = "helvetica")]
        font: String,
        /// Text color as RRGGBB.
        #[arg(long, default_value = "000000")]
        color: String,
        /// Baseline distance as a multiple of the size.
        #[arg(long, default_value_t = 1.2)]
        line_spacing: f32,
    },
    /// Recognize the text of scanned pages (OCR) and add it as an invisible
    /// layer, so it can be selected and searched. Pages with text are skipped.
    Ocr {
        /// The PDF to read (not needed with --languages).
        #[arg(required_unless_present = "languages")]
        input: Option<PathBuf>,
        #[arg(short, long, required_unless_present = "languages")]
        output: Option<PathBuf>,
        /// Pages to recognize (default: all).
        #[arg(short, long, default_value = "all")]
        pages: String,
        /// Language code from --languages (default: English).
        #[arg(short, long)]
        language: Option<String>,
        /// OCR engine: the system's own, or the `tesseract` command.
        #[arg(long, value_enum, default_value = "system")]
        engine: ops::EngineArg,
        /// List the languages the OCR engine reads, and stop.
        #[arg(long)]
        languages: bool,
    },
    /// Place a PNG (alpha is kept) on a page.
    AddImage {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Page number (one-based).
        #[arg(long)]
        page: usize,
        /// Left,bottom,right,top in points from the page's bottom left.
        #[arg(long)]
        rect: String,
        image: PathBuf,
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
            rects: vec![Rect::new(l, b, r, t).normalized()],
        }),
        _ => Err(bad()),
    }
}

fn parse_rect(s: &str) -> Result<Rect> {
    let v: Vec<f32> = s
        .split(',')
        .map(|n| n.trim().parse::<f32>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("--rect {s:?}: expected four numbers l,b,r,t"))?;
    match v[..] {
        [left, bottom, right, top] => Ok(Rect {
            left,
            bottom,
            right,
            top,
        }),
        _ => anyhow::bail!("--rect {s:?}: expected four numbers l,b,r,t"),
    }
}

fn parse_color(s: &str) -> Result<[u8; 3]> {
    let hex = s.trim_start_matches('#');
    let ok = hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit());
    anyhow::ensure!(ok, "--color {s:?}: expected RRGGBB");
    let n = u32::from_str_radix(hex, 16)?;
    Ok([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// A one-based page number from the command line, as an index.
fn page_index(page: usize) -> Result<usize> {
    page.checked_sub(1)
        .context("--page is one-based; the first page is 1")
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn field_json(f: &FormField) -> String {
    let options: Vec<_> = f.options.iter().map(|o| json_string(o)).collect();
    format!(
        "{{\"page\":{},\"name\":{},\"kind\":{},\"value\":{},\"options\":[{}],\"read_only\":{},\"rect\":[{},{},{},{}]}}",
        f.page + 1,
        json_string(&f.name),
        json_string(f.kind.label()),
        f.value.as_deref().map_or("null".into(), json_string),
        options.join(","),
        f.read_only,
        f.rect.left,
        f.rect.bottom,
        f.rect.right,
        f.rect.top
    )
}

fn field_row(f: &FormField) -> String {
    let mut row = format!(
        "{:>4}  {:<9} {:<24} {}",
        f.page + 1,
        f.kind.label(),
        f.name,
        f.value.as_deref().unwrap_or("-")
    );
    if !f.options.is_empty() {
        row.push_str(&format!("  [{}]", f.options.join(" | ")));
    }
    if f.read_only {
        row.push_str("  (read-only)");
    }
    row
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
            no_tables,
        } => {
            let doc = open(&input)?;
            let pages = pages::parse_page_ranges(&spec, doc.page_count())?;
            let options = MarkdownOptions {
                images: !stdout,
                tables: !no_tables,
            };
            let md = doc.markdown(&pages, &options)?;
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
        Command::Fields { input, json } => {
            let fields = open(&input)?.form_fields()?;
            if json {
                let items: Vec<_> = fields.iter().map(field_json).collect();
                lines.push(format!("[{}]", items.join(",")));
            } else if fields.is_empty() {
                lines.push("No form fields.".into());
            } else {
                lines.push(format!("{:>4}  {:<9} {:<24} VALUE", "PAGE", "KIND", "NAME"));
                lines.extend(fields.iter().map(field_row));
            }
        }
        Command::Fill {
            input,
            output,
            flatten,
            values,
        } => {
            let pairs: Vec<(String, String)> = values
                .iter()
                .map(|v| {
                    v.split_once('=')
                        .map(|(n, val)| (n.to_string(), val.to_string()))
                        .with_context(|| format!("{v:?}: expected NAME=VALUE"))
                })
                .collect::<Result<_>>()?;
            let mut doc = open(&input)?;
            let sets: Vec<(&str, FieldValue)> = pairs
                .iter()
                .map(|(n, v)| (n.as_str(), FieldValue::Text(v.clone())))
                .collect();
            doc.set_fields(&sets)?;
            if flatten {
                doc.flatten_forms()?;
            }
            doc.save(&output)?;
            lines.push(output.display().to_string());
        }
        Command::AddText {
            input,
            output,
            page,
            x,
            y,
            size,
            text,
            font,
            color,
            line_spacing,
        } => {
            let mut doc = open(&input)?;
            let style = TextStyle {
                font,
                size,
                color: parse_color(&color)?,
                line_spacing,
            };
            doc.add_text(page_index(page)?, x, y, &text.replace("\\n", "\n"), &style)?;
            doc.save(&output)?;
            lines.push(output.display().to_string());
        }
        Command::Ocr {
            input,
            output,
            pages: spec,
            language,
            engine,
            languages,
        } => {
            use pumapdf_core::ocr;
            let engine: ocr::Engine = engine.into();
            if languages {
                let langs = ocr::languages_with(engine)?;
                let name = if engine == ocr::Engine::Tesseract {
                    "Tesseract"
                } else {
                    ocr::engine_name()
                };
                lines.push(format!("{name} languages:"));
                lines.extend(langs.iter().map(|l| format!("{}\t{}", l.code, l.name)));
                return Ok(lines);
            }
            let (Some(input), Some(output)) = (input, output) else {
                return Err(anyhow::anyhow!("give the input PDF and -o OUTPUT"));
            };
            let lang = ops::resolve_language(engine, language.as_deref())?;
            let (words, done, total) =
                ops::ocr_file(&input, &output, &spec, engine, &lang, &cli.password)?;
            lines.push(format!(
                "{words} words on {done} of {total} pages; {}",
                output.display()
            ));
        }
        Command::Merge {
            inputs,
            output,
            overwrite,
        } => {
            anyhow::ensure!(
                overwrite || !output.exists(),
                "{} already exists (use --overwrite to replace it)",
                output.display()
            );
            let files = jobs::expand_inputs(&inputs)?;
            let pages = ops::merge_files(&files, &output, &cli.password)?;
            lines.push(format!(
                "{pages} pages from {} file(s); {}",
                files.len(),
                output.display()
            ));
        }
        Command::Reorder {
            input,
            order,
            output,
            overwrite,
        } => {
            anyhow::ensure!(
                overwrite || !output.exists(),
                "{} already exists (use --overwrite to replace it)",
                output.display()
            );
            ops::reorder_file(&input, &order, &output, &cli.password)?;
            lines.push(output.display().to_string());
        }
        Command::Compare {
            a,
            b,
            visual,
            dpi,
            threshold,
            json,
            report,
            diff_dir,
        } => {
            let args = ops::CompareArgs {
                visual,
                dpi,
                threshold,
                json,
            };
            let (text, differs) =
                ops::compare_files(&a, &b, &args, diff_dir.as_deref(), &cli.password)?;
            match report {
                Some(path) => {
                    std::fs::write(&path, format!("{text}\n"))
                        .with_context(|| format!("write {}", path.display()))?;
                    lines.push(format!(
                        "{}; report in {}",
                        if differs {
                            "The documents differ"
                        } else {
                            "The documents are identical"
                        },
                        path.display()
                    ));
                }
                None => lines.push(text),
            }
            if differs {
                return Err(jobs::ExitWith {
                    code: jobs::EXIT_DIFFERENT,
                    lines,
                }
                .into());
            }
        }
        Command::Batch { op } => return ops::batch(op, &cli.password),
        Command::AddImage {
            input,
            output,
            page,
            rect,
            image,
        } => {
            let mut doc = open(&input)?;
            let png = std::fs::read(&image).with_context(|| format!("read {}", image.display()))?;
            doc.add_image(page_index(page)?, parse_rect(&rect)?, &png)?;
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
            // Batch and compare print their report, then exit with their code.
            if let Some(x) = e.downcast_ref::<jobs::ExitWith>() {
                x.lines.iter().for_each(|l| println!("{l}"));
                eprintln!("pumapdf: {x}");
                std::process::exit(x.code);
            }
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

    #[test]
    fn ocr_lists_languages_and_makes_a_scan_searchable() {
        if pumapdf_core::ocr::languages().is_err() {
            eprintln!("no OCR engine here; skipped");
            return;
        }
        let langs = cli(&["ocr", "--languages"]).unwrap();
        assert!(langs.len() > 1, "{langs:?}");
        let dir = tempfile::tempdir().unwrap();
        let picture = numbered_pdf(1).render_dpi(0, 300.0).unwrap();
        let mut scan = Document::new_empty().unwrap();
        scan.insert_image_page(0, &image::DynamicImage::ImageRgba8(picture), (612.0, 792.0))
            .unwrap();
        let input = dir.path().join("scan.pdf");
        scan.save(&input).unwrap();
        let out = dir.path().join("out.pdf");
        let lines = cli(&["ocr", input.to_str().unwrap(), "-o", out.to_str().unwrap()]).unwrap();
        assert!(lines[0].contains("on 1 of 1 pages"), "{lines:?}");
        assert!(Document::open(&out)
            .unwrap()
            .page_text(0)
            .unwrap()
            .contains("Page"));
        assert!(cli(&[
            "ocr",
            input.to_str().unwrap(),
            "-o",
            "x.pdf",
            "-l",
            "xx-nope"
        ])
        .is_err());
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

    fn form_file(dir: &Path) -> String {
        let path = dir.join("form.pdf");
        std::fs::write(&path, pumapdf_core::document::testing::form_pdf_bytes()).unwrap();
        path.to_string_lossy().into_owned()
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
    fn fields_prints_a_table_and_json() {
        let dir = tempfile::tempdir().unwrap();
        let input = form_file(dir.path());
        let table = cli(&["fields", &input]).unwrap();
        assert!(table[0].contains("NAME"));
        assert!(table
            .iter()
            .any(|l| l.contains("name") && l.contains("Ada")));
        assert!(table
            .iter()
            .any(|l| l.contains("country") && l.contains("Canada | France")));
        assert!(table
            .iter()
            .any(|l| l.contains("ro") && l.contains("(read-only)")));
        let json = cli(&["fields", &input, "--json"]).unwrap().remove(0);
        assert!(
            json.starts_with("[{\"page\":1,\"name\":\"name\",\"kind\":\"text\",\"value\":\"Ada\""),
            "{json}"
        );
        assert!(json.contains("\"options\":[\"small\",\"large\"]"), "{json}");
    }

    #[test]
    fn fill_sets_values_and_can_flatten() {
        let dir = tempfile::tempdir().unwrap();
        let input = form_file(dir.path());
        let out = dir.path().join("out.pdf");
        let out_s = out.to_str().unwrap();
        cli(&[
            "fill",
            &input,
            "-o",
            out_s,
            "name=Grace = Hopper",
            "agree=yes",
            "country=Japan",
            "size=large",
        ])
        .unwrap();
        let f = |name: &str| {
            Document::open(&out)
                .unwrap()
                .form_fields()
                .unwrap()
                .into_iter()
                .find(|f| f.name == name)
                .unwrap()
                .value
        };
        assert_eq!(f("name").as_deref(), Some("Grace = Hopper"));
        assert_eq!(f("agree").as_deref(), Some("Yes"));
        assert_eq!(f("country").as_deref(), Some("Japan"));
        assert_eq!(f("size").as_deref(), Some("large"));
        cli(&["fill", &input, "-o", out_s, "--flatten", "name=Flat"]).unwrap();
        assert!(Document::open(&out)
            .unwrap()
            .form_fields()
            .unwrap()
            .is_empty());
        assert!(cli(&["fill", &input, "-o", out_s, "nope=1"]).is_err());
        assert!(cli(&["fill", &input, "-o", out_s, "novalue"]).is_err());
    }

    #[test]
    fn add_text_and_add_image_write_a_new_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let input = sample(dir.path(), 2);
        let out = dir.path().join("out.pdf");
        let out_s = out.to_str().unwrap();
        cli(&[
            "add-text",
            &input,
            "-o",
            out_s,
            "--page",
            "2",
            "--x",
            "100",
            "--y",
            "400",
            "--size",
            "18",
            "--color",
            "ff0000",
            "--text",
            "Hello\\nWorld",
        ])
        .unwrap();
        let doc = Document::open(&out).unwrap();
        let text = doc.page_text(1).unwrap();
        assert!(text.contains("Hello") && text.contains("World"), "{text:?}");
        assert!(!doc.page_text(0).unwrap().contains("Hello"));
        let png = dir.path().join("s.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255]))
            .save(&png)
            .unwrap();
        cli(&[
            "add-image",
            out_s,
            "-o",
            out_s,
            "--page",
            "1",
            "--rect",
            "100,100,200,150",
            png.to_str().unwrap(),
        ])
        .unwrap();
        let img = Document::open(&out).unwrap().render(0, 1.0).unwrap();
        assert_eq!(img.get_pixel(150, 792 - 125).0, [0, 0, 0, 255]);
        assert!(cli(&[
            "add-text", &input, "-o", out_s, "--page", "0", "--x", "1", "--y", "1", "--text", "x"
        ])
        .is_err());
        assert!(cli(&[
            "add-image",
            &input,
            "-o",
            out_s,
            "--page",
            "1",
            "--rect",
            "1,2,3",
            png.to_str().unwrap()
        ])
        .is_err());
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

    fn exit_code(r: Result<Vec<String>>) -> i32 {
        match r {
            Ok(_) => 0,
            Err(e) => e.downcast_ref::<jobs::ExitWith>().map_or(1, |x| x.code),
        }
    }

    fn p(dir: &Path, name: &str) -> String {
        dir.join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn merge_and_reorder() {
        let d = tempfile::tempdir().unwrap();
        numbered_pdf(2).save(d.path().join("a.pdf")).unwrap();
        numbered_pdf(3).save(d.path().join("b.pdf")).unwrap();
        let out = p(d.path(), "m.pdf");
        let l = cli(&[
            "merge",
            &p(d.path(), "b.pdf"),
            &p(d.path(), "a.pdf"),
            "-o",
            &out,
        ])
        .unwrap();
        assert!(l[0].starts_with("5 pages from 2"), "{l:?}");
        assert_eq!(
            page_numbers(&Document::open(&out).unwrap()),
            vec![1, 2, 3, 1, 2]
        );
        // An existing output is kept unless asked.
        assert!(cli(&["merge", &p(d.path(), "a.pdf"), "-o", &out]).is_err());
        let r = p(d.path(), "r.pdf");
        cli(&[
            "reorder",
            &p(d.path(), "b.pdf"),
            "--order",
            "3,rest",
            "-o",
            &r,
        ])
        .unwrap();
        assert_eq!(page_numbers(&Document::open(&r).unwrap()), vec![3, 1, 2]);
        assert!(cli(&[
            "reorder",
            &p(d.path(), "b.pdf"),
            "--order",
            "1,2",
            "-o",
            &p(d.path(), "x.pdf")
        ])
        .is_err());
    }

    #[test]
    fn compare_exit_codes_and_report() {
        let d = tempfile::tempdir().unwrap();
        numbered_pdf(2).save(d.path().join("a.pdf")).unwrap();
        numbered_pdf(2).save(d.path().join("same.pdf")).unwrap();
        numbered_pdf(3).save(d.path().join("more.pdf")).unwrap();
        let (a, same, more) = (
            p(d.path(), "a.pdf"),
            p(d.path(), "same.pdf"),
            p(d.path(), "more.pdf"),
        );
        assert_eq!(exit_code(cli(&["compare", &a, &same, "--visual"])), 0);
        let r = cli(&["compare", &a, &more]);
        assert_eq!(exit_code(r), jobs::EXIT_DIFFERENT);
        let rep = p(d.path(), "rep.json");
        let r = cli(&["compare", &a, &more, "--json", "--report", &rep]);
        assert_eq!(exit_code(r), jobs::EXIT_DIFFERENT);
        assert!(std::fs::read_to_string(&rep)
            .unwrap()
            .contains("\"identical\":false"));
        let diffs = p(d.path(), "diffs");
        let _ = cli(&["compare", &a, &more, "--visual", "--diff-dir", &diffs]);
        assert!(!Path::new(&diffs).exists(), "pages 1-2 render the same");
    }

    #[test]
    fn batch_split_with_template_dry_run_and_jobs() {
        let d = tempfile::tempdir().unwrap();
        for (n, pages) in [("one", 3), ("two", 2)] {
            numbered_pdf(pages)
                .save(d.path().join(format!("{n}.pdf")))
                .unwrap();
        }
        let out = p(d.path(), "out");
        let glob = p(d.path(), "*.pdf");
        let l = cli(&[
            "batch",
            "split",
            &glob,
            "-o",
            &out,
            "-e",
            "2",
            "-t",
            "{stem}_{n}.pdf",
            "--dry-run",
        ])
        .unwrap();
        assert!(
            l.iter().any(|x| x.contains("one_01.pdf"))
                && l.last().unwrap().contains("nothing written"),
            "{l:?}"
        );
        assert!(!Path::new(&out).exists());
        let l = cli(&[
            "batch",
            "split",
            &glob,
            "-o",
            &out,
            "-e",
            "2",
            "-t",
            "{stem}_{n}.pdf",
            "-j",
            "2",
        ])
        .unwrap();
        assert!(
            l.last().unwrap().contains("2 job(s): 2 ok, 0 failed"),
            "{l:?}"
        );
        let two = Document::open(d.path().join("out/one_02.pdf")).unwrap();
        assert_eq!(page_numbers(&two), vec![3]);
        // Running it again refuses to overwrite.
        assert_eq!(
            exit_code(cli(&[
                "batch",
                "split",
                &glob,
                "-o",
                &out,
                "-e",
                "2",
                "-t",
                "{stem}_{n}.pdf"
            ])),
            1
        );
    }

    #[test]
    fn batch_failures_and_compare_use_their_exit_codes() {
        let d = tempfile::tempdir().unwrap();
        numbered_pdf(2).save(d.path().join("good.pdf")).unwrap();
        std::fs::write(d.path().join("bad.pdf"), b"not a pdf").unwrap();
        let glob = p(d.path(), "*.pdf");
        let out = p(d.path(), "o");
        let r = cli(&["batch", "reorder", &glob, "--order", "reverse", "-o", &out]);
        assert_eq!(exit_code(r), jobs::EXIT_JOBS_FAILED);
        assert!(Path::new(&d.path().join("o/good-reordered.pdf")).exists());
        // Compare a folder against a changed copy.
        let other = d.path().join("other");
        std::fs::create_dir(&other).unwrap();
        numbered_pdf(3).save(other.join("good.pdf")).unwrap();
        let r = cli(&[
            "batch",
            "compare",
            &p(d.path(), "good.pdf"),
            "--against",
            other.to_str().unwrap(),
            "-o",
            &p(d.path(), "rep"),
        ]);
        assert_eq!(exit_code(r), jobs::EXIT_DIFFERENT);
        assert!(d.path().join("rep/good-compare.txt").exists());
        // Merge everything good into one file per folder.
        let r = cli(&[
            "batch",
            "merge",
            &p(d.path(), "good.pdf"),
            &p(d.path(), "o/good-reordered.pdf"),
            "-o",
            &p(d.path(), "mm"),
        ])
        .unwrap();
        assert!(r.last().unwrap().contains("1 ok"), "{r:?}");
        assert_eq!(
            page_numbers(&Document::open(d.path().join("mm/merged.pdf")).unwrap()).len(),
            4
        );
    }

    #[test]
    fn ocr_with_tesseract_engine() {
        if pumapdf_core::ocr::tesseract::find().is_none() {
            let e = cli(&["ocr", "--languages", "--engine", "tesseract"]).unwrap_err();
            assert!(e.to_string().contains("tesseract"), "{e}");
            return;
        }
        let l = cli(&["ocr", "--languages", "--engine", "tesseract"]).unwrap();
        assert!(l.len() > 1, "{l:?}");
    }
}
