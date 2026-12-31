// SPDX-License-Identifier: AGPL-3.0-or-later
//! Merge, reorder, split, OCR and compare as file operations, and the
//! `batch` command that applies them to many files (see [`crate::jobs`]).

use crate::jobs::{
    check_template, expand_inputs, finish, render_template, run_jobs, stem, Job, JobOk,
};
use anyhow::{bail, Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use pumapdf_core::compare::{self, CompareOptions};
use pumapdf_core::merge::parse_order;
use pumapdf_core::ocr::{self, Engine};
use pumapdf_core::{pages, Document};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub type Password = Option<String>;

fn open(path: &Path, password: &Password) -> Result<Document> {
    Document::open_with_password(path, password.as_deref())
        .with_context(|| format!("open {}", path.display()))
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

/// Merge `inputs` into `output`; returns the page count.
pub fn merge_files(inputs: &[PathBuf], output: &Path, password: &Password) -> Result<usize> {
    let docs = inputs
        .iter()
        .map(|p| open(p, password))
        .collect::<Result<Vec<_>>>()?;
    let refs: Vec<&Document> = docs.iter().collect();
    let merged = Document::merge(&refs)?;
    ensure_parent(output)?;
    merged.save(output)?;
    Ok(merged.page_count())
}

pub fn reorder_file(
    input: &Path,
    order: &str,
    output: &Path,
    password: &Password,
) -> Result<usize> {
    let doc = open(input, password)?;
    let order = parse_order(order, doc.page_count())?;
    let out = doc.reordered(&order)?;
    ensure_parent(output)?;
    out.save(output)?;
    Ok(out.page_count())
}

#[derive(Clone, Copy, ValueEnum, Debug, PartialEq, Eq)]
pub enum EngineArg {
    /// macOS Vision, Windows OCR, or Tesseract on Linux.
    System,
    /// The `tesseract` command (any platform).
    Tesseract,
}

impl From<EngineArg> for Engine {
    fn from(e: EngineArg) -> Engine {
        match e {
            EngineArg::System => Engine::System,
            EngineArg::Tesseract => Engine::Tesseract,
        }
    }
}

/// The language code to use: `language` if the engine has it, else English.
pub fn resolve_language(engine: Engine, language: Option<&str>) -> Result<String> {
    let langs = ocr::languages_with(engine)?;
    Ok(match language {
        Some(code) => langs
            .iter()
            .find(|l| l.code.eq_ignore_ascii_case(code))
            .map(|l| l.code.clone())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{code:?} is not an OCR language here; see `pumapdf ocr --languages`"
                )
            })?,
        None => langs[ocr::default_index(&langs).unwrap_or(0)].code.clone(),
    })
}

/// OCR the pages of `input` that have no text and write `output`.
/// Returns (words added, pages recognized, pages asked for).
pub fn ocr_file(
    input: &Path,
    output: &Path,
    spec: &str,
    engine: Engine,
    lang: &str,
    password: &Password,
) -> Result<(usize, usize, usize)> {
    let mut doc = open(input, password)?;
    let pages = pages::parse_page_ranges(spec, doc.page_count())?;
    let (mut done, mut words) = (0, 0);
    for &p in &pages {
        if doc.text_char_count(p)? >= ocr::TEXT_PAGE_CHARS {
            continue;
        }
        let n = doc.ocr_page_with(engine, p, lang)?;
        if n > 0 {
            done += 1;
            words += n;
        }
    }
    ensure_parent(output)?;
    doc.save(output)?;
    Ok((words, done, pages.len()))
}

/// Groups of pages for a split: ranges separated by `;`, else every N pages.
pub fn split_groups(
    count: usize,
    every: Option<usize>,
    ranges: Option<&str>,
) -> Result<Vec<Vec<usize>>> {
    Ok(match (every, ranges) {
        (_, Some(r)) => r
            .split(';')
            .filter(|s| !s.trim().is_empty())
            .map(|s| pages::parse_page_ranges(s, count))
            .collect::<Result<Vec<_>, _>>()?,
        (Some(n), None) => pages::split_every(count, n),
        (None, None) => pages::split_every(count, 1),
    })
}

/// Output files for splitting `input` into `parts` parts.
pub fn split_outputs(input: &Path, parts: usize, dir: &Path, template: &str) -> Vec<PathBuf> {
    let width = parts.max(1).to_string().len().max(2);
    (1..=parts)
        .map(|n| dir.join(render_template(template, input, "split", n, width)))
        .collect()
}

pub fn split_file(
    input: &Path,
    groups: &[Vec<usize>],
    outputs: &[PathBuf],
    password: &Password,
) -> Result<usize> {
    let doc = open(input, password)?;
    for (g, o) in groups.iter().zip(outputs) {
        ensure_parent(o)?;
        doc.extract_pages(g)?.save(o)?;
    }
    Ok(outputs.len())
}

#[derive(Clone, Debug)]
pub struct CompareArgs {
    pub visual: bool,
    pub dpi: f32,
    pub threshold: u8,
    pub json: bool,
}

/// Compare two files; returns the report (text or JSON) and whether they
/// differ. With `diff_dir`, a picture of each visually different page is
/// written there as `<stem of b>-pNNN-diff.png`.
pub fn compare_files(
    a: &Path,
    b: &Path,
    args: &CompareArgs,
    diff_dir: Option<&Path>,
    password: &Password,
) -> Result<(String, bool)> {
    let (da, db) = (open(a, password)?, open(b, password)?);
    let opts = CompareOptions {
        visual: args.visual,
        dpi: args.dpi,
        threshold: args.threshold,
        keep_images: diff_dir.is_some(),
    };
    let report = compare::compare(&da, &db, &opts)?;
    if let Some(dir) = diff_dir {
        for p in &report.pages {
            if let Some(img) = &p.diff_image {
                std::fs::create_dir_all(dir)?;
                img.save(dir.join(format!("{}-p{:03}-diff.png", stem(b), p.page)))?;
            }
        }
    }
    let (na, nb) = (a.display().to_string(), b.display().to_string());
    let text = if args.json {
        report.to_json(&na, &nb)
    } else {
        report.to_text(&na, &nb).trim_end().to_string()
    };
    Ok((text, !report.identical()))
}

// ------------------------------------------------------------- batch CLI

/// Options shared by every batch operation.
#[derive(Args, Debug, Clone)]
pub struct Common {
    /// PDF files, folders (their PDFs) or globs such as `scans/**/*.pdf`.
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,
    /// Folder for the results (default: next to each input).
    #[arg(short, long)]
    pub out_dir: Option<PathBuf>,
    /// File name template: {stem}, {name}, {n} (part number) and {op}.
    #[arg(short, long)]
    pub template: Option<String>,
    /// Files processed at once (0 = one per CPU).
    #[arg(short, long, default_value_t = 1)]
    pub jobs: usize,
    /// List what would be written and stop.
    #[arg(long)]
    pub dry_run: bool,
    /// Replace output files that exist.
    #[arg(long)]
    pub overwrite: bool,
}

/// `pumapdf batch <operation>`. Exit codes: 0 ok, 1 error before any job
/// ran, 2 bad command line, 3 a job failed, 4 `compare` found differences.
#[derive(Subcommand, Debug)]
pub enum BatchOp {
    /// Merge all inputs into one PDF (default `merged.pdf`), or one per folder.
    Merge {
        #[command(flatten)]
        common: Common,
        /// One merged file per input folder (`<folder>-merged.pdf`).
        #[arg(long)]
        per_folder: bool,
    },
    /// Split every input (default template `{stem}-part{n}.pdf`).
    Split {
        #[command(flatten)]
        common: Common,
        /// Pages per part (default 1).
        #[arg(short, long, conflicts_with = "ranges")]
        every: Option<usize>,
        /// Ranges separated by `;`, e.g. "1-3;4-".
        #[arg(short, long)]
        ranges: Option<String>,
    },
    /// Reorder the pages of every input (default `{stem}-reordered.pdf`).
    Reorder {
        #[command(flatten)]
        common: Common,
        /// `reverse`, or a page list such as `3,1,2` or `5,rest`.
        #[arg(long)]
        order: String,
    },
    /// OCR every input (default `{stem}-ocr.pdf`).
    Ocr {
        #[command(flatten)]
        common: Common,
        #[arg(short, long, default_value = "all")]
        pages: String,
        #[arg(short, long)]
        language: Option<String>,
        #[arg(long, value_enum, default_value = "system")]
        engine: EngineArg,
    },
    /// Compare each input with the file of the same name in --against.
    Compare {
        #[command(flatten)]
        common: Common,
        /// Folder holding the other version of each file.
        #[arg(long)]
        against: PathBuf,
        /// Also compare the rendered pages.
        #[arg(long)]
        visual: bool,
        #[arg(long, default_value_t = 72.0)]
        dpi: f32,
        #[arg(long, default_value_t = 16)]
        threshold: u8,
        /// Write JSON reports instead of text.
        #[arg(long)]
        json: bool,
    },
}

fn out_for(input: &Path, dir: &Option<PathBuf>) -> PathBuf {
    match dir {
        Some(d) => d.clone(),
        None => input
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
    }
}

fn label(p: &Path) -> String {
    p.display().to_string()
}

fn template_or(common: &Common, default: &str) -> Result<String> {
    let t = common.template.clone().unwrap_or_else(|| default.into());
    check_template(&t)?;
    Ok(t)
}

fn failing(input: &Path, e: anyhow::Error) -> Job {
    let msg = format!("{e:#}");
    Job {
        label: label(input),
        outputs: vec![],
        run: Box::new(move || bail!("{msg}")),
    }
}

/// One job per input, writing `template` in the output folder.
fn simple_jobs<F>(
    common: &Common,
    template: &str,
    op: &str,
    f: F,
    pw: &Password,
) -> Result<Vec<Job>>
where
    F: Fn(&Path, &Path, &Password) -> Result<String> + Send + Clone + 'static,
{
    Ok(expand_inputs(&common.inputs)?
        .into_iter()
        .map(|input| {
            let name = render_template(template, &input, op, 1, 1);
            let out = out_for(&input, &common.out_dir).join(name);
            let (i2, o2, f, pw) = (input.clone(), out.clone(), f.clone(), pw.clone());
            Job {
                label: label(&input),
                outputs: vec![out],
                run: Box::new(move || {
                    let line = f(&i2, &o2, &pw)?;
                    Ok(JobOk {
                        line: format!("{line} -> {}", o2.display()),
                        differs: false,
                    })
                }),
            }
        })
        .collect())
}

fn merge_jobs(common: &Common, per_folder: bool, pw: &Password) -> Result<Vec<Job>> {
    let template = template_or(common, "merged.pdf")?;
    let mut groups: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for i in expand_inputs(&common.inputs)? {
        let key = if per_folder {
            out_for(&i, &None)
        } else {
            PathBuf::new()
        };
        groups.entry(key).or_default().push(i);
    }
    Ok(groups
        .into_iter()
        .map(|(folder, files)| {
            let name = if per_folder && common.template.is_none() {
                let f = std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone());
                let n = f
                    .file_name()
                    .map_or("folder".into(), |n| n.to_string_lossy().into_owned());
                format!("{n}-merged.pdf")
            } else {
                template.clone()
            };
            let dir = match (&common.out_dir, per_folder) {
                (Some(d), _) => d.clone(),
                (None, true) => folder,
                (None, false) => out_for(&files[0], &None),
            };
            let out = dir.join(name.replace("{op}", "merge"));
            let (o2, pw) = (out.clone(), pw.clone());
            Job {
                label: format!("{} file(s)", files.len()),
                outputs: vec![out],
                run: Box::new(move || {
                    let n = merge_files(&files, &o2, &pw)?;
                    Ok(JobOk {
                        line: format!("{n} pages -> {}", o2.display()),
                        differs: false,
                    })
                }),
            }
        })
        .collect())
}

fn split_jobs(
    common: &Common,
    every: Option<usize>,
    ranges: Option<&str>,
    pw: &Password,
) -> Result<Vec<Job>> {
    let template = template_or(common, "{stem}-part{n}.pdf")?;
    let mut jobs = Vec::new();
    for input in expand_inputs(&common.inputs)? {
        let dir = out_for(&input, &common.out_dir);
        // Opened here to learn the page count, so a dry run lists real files.
        let planned = open(&input, pw).and_then(|d| split_groups(d.page_count(), every, ranges));
        match planned {
            Ok(groups) => {
                let outputs = split_outputs(&input, groups.len(), &dir, &template);
                let (i2, o2, pw) = (input.clone(), outputs.clone(), pw.clone());
                jobs.push(Job {
                    label: label(&input),
                    outputs,
                    run: Box::new(move || {
                        let n = split_file(&i2, &groups, &o2, &pw)?;
                        Ok(JobOk {
                            line: format!("{n} part(s)"),
                            differs: false,
                        })
                    }),
                });
            }
            Err(e) => jobs.push(failing(&input, e)),
        }
    }
    Ok(jobs)
}

fn compare_jobs(
    common: &Common,
    against: &Path,
    args: &CompareArgs,
    pw: &Password,
) -> Result<Vec<Job>> {
    let ext = if args.json { "json" } else { "txt" };
    let template = template_or(common, &format!("{{stem}}-compare.{ext}"))?;
    let mut jobs = Vec::new();
    for input in expand_inputs(&common.inputs)? {
        let other = against.join(input.file_name().unwrap_or_default());
        let report = common
            .out_dir
            .as_ref()
            .map(|d| d.join(render_template(&template, &input, "compare", 1, 1)));
        let (i2, pw, args, dd) = (
            input.clone(),
            pw.clone(),
            args.clone(),
            common.out_dir.clone(),
        );
        jobs.push(Job {
            label: label(&input),
            outputs: report.iter().cloned().collect(),
            run: Box::new(move || {
                if !other.is_file() {
                    bail!(
                        "{} has no counterpart in the --against folder",
                        i2.display()
                    );
                }
                let (text, differs) = compare_files(&i2, &other, &args, dd.as_deref(), &pw)?;
                if let Some(r) = report {
                    ensure_parent(&r)?;
                    std::fs::write(&r, format!("{text}\n"))?;
                }
                let line = if differs { "differs" } else { "identical" };
                Ok(JobOk {
                    line: line.into(),
                    differs,
                })
            }),
        });
    }
    Ok(jobs)
}

/// Plan and run a batch operation; the lines to print, or an
/// [`crate::jobs::ExitWith`] error for exit codes 3 and 4.
pub fn batch(op: BatchOp, pw: &Password) -> Result<Vec<String>> {
    let (common, jobs) = match op {
        BatchOp::Merge { common, per_folder } => {
            let j = merge_jobs(&common, per_folder, pw)?;
            (common, j)
        }
        BatchOp::Split {
            common,
            every,
            ranges,
        } => {
            let j = split_jobs(&common, every, ranges.as_deref(), pw)?;
            (common, j)
        }
        BatchOp::Reorder { common, order } => {
            let t = template_or(&common, "{stem}-reordered.pdf")?;
            let j = simple_jobs(
                &common,
                &t,
                "reorder",
                move |i, o, pw| Ok(format!("{} pages", reorder_file(i, &order, o, pw)?)),
                pw,
            )?;
            (common, j)
        }
        BatchOp::Ocr {
            common,
            pages,
            language,
            engine,
        } => {
            let t = template_or(&common, "{stem}-ocr.pdf")?;
            let engine: Engine = engine.into();
            // Fail once, early, when the engine or the language is missing.
            let lang = resolve_language(engine, language.as_deref())?;
            let j = simple_jobs(
                &common,
                &t,
                "ocr",
                move |i, o, pw| {
                    let (words, done, total) = ocr_file(i, o, &pages, engine, &lang, pw)?;
                    Ok(format!("{words} words on {done} of {total} pages"))
                },
                pw,
            )?;
            (common, j)
        }
        BatchOp::Compare {
            common,
            against,
            visual,
            dpi,
            threshold,
            json,
        } => {
            let args = CompareArgs {
                visual,
                dpi,
                threshold,
                json,
            };
            let j = compare_jobs(&common, &against, &args, pw)?;
            (common, j)
        }
    };
    if jobs.is_empty() {
        bail!("no input files");
    }
    finish(run_jobs(
        jobs,
        common.jobs,
        common.dry_run,
        common.overwrite,
    )?)
}
