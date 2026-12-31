// SPDX-License-Identifier: AGPL-3.0-or-later
//! Plumbing for batch work: input expansion (files, folders, globs), output
//! templates, a thread pool of jobs, dry runs and exit codes.
//!
//! Exit codes: 0 success, 1 error, 2 bad command line, 3 one or more batch
//! jobs failed, 4 `compare` found differences.

use anyhow::{bail, Result};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const EXIT_JOBS_FAILED: i32 = 3;
pub const EXIT_DIFFERENT: i32 = 4;

/// An error that carries an exit code and the lines to print before exiting.
#[derive(Debug)]
pub struct ExitWith {
    pub code: i32,
    pub lines: Vec<String>,
}

impl fmt::Display for ExitWith {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            EXIT_JOBS_FAILED => write!(f, "one or more jobs failed"),
            EXIT_DIFFERENT => write!(f, "the documents differ"),
            c => write!(f, "exit code {c}"),
        }
    }
}
impl std::error::Error for ExitWith {}

/// Finish a command: its lines on success, or an [`ExitWith`] error.
pub fn finish(r: ExitWith) -> Result<Vec<String>> {
    if r.code == 0 {
        Ok(r.lines)
    } else {
        Err(r.into())
    }
}

// ---------------------------------------------------------------- inputs

/// `*` (any run of characters) and `?` (one character) matching.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

fn has_glob(s: &str) -> bool {
    s.contains(['*', '?'])
}

fn is_pdf(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

fn sorted_children(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

/// Expand glob components below `base`; `**` matches any depth of folders.
fn walk(base: PathBuf, comps: &[String], out: &mut Vec<PathBuf>) {
    let Some((head, tail)) = comps.split_first() else {
        out.push(base);
        return;
    };
    if head == "**" {
        walk(base.clone(), tail, out);
        for c in sorted_children(&base).into_iter().filter(|c| c.is_dir()) {
            walk(c, comps, out);
        }
    } else if has_glob(head) {
        for c in sorted_children(&base) {
            let name = c.file_name().map(|n| n.to_string_lossy().into_owned());
            if name.is_some_and(|n| !n.starts_with('.') && glob_match(head, &n))
                && (tail.is_empty() || c.is_dir())
            {
                walk(c, tail, out);
            }
        }
    } else {
        walk(base.join(head), tail, out);
    }
}

/// Turn command-line inputs into PDF files. A folder gives the PDFs directly
/// in it (sorted by name); a pattern with `*`, `?` or `**` is expanded here (a
/// shell usually does it first); anything else must be an existing file.
/// Duplicates are dropped, keeping the first.
pub fn expand_inputs(args: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = Vec::new();
    for arg in args {
        let text = arg.to_string_lossy();
        if has_glob(&text) || text.contains("**") {
            let mut comps: Vec<String> = Vec::new();
            let mut base = PathBuf::new();
            for c in arg.components() {
                let s = c.as_os_str().to_string_lossy().into_owned();
                if comps.is_empty() && !has_glob(&s) {
                    base.push(c.as_os_str());
                } else {
                    comps.push(s);
                }
            }
            if base.as_os_str().is_empty() {
                base.push(".");
            }
            let mut found = Vec::new();
            walk(base, &comps, &mut found);
            found.retain(|p| p.is_file() && is_pdf(p));
            if found.is_empty() {
                bail!("{text:?} matches no PDF files");
            }
            out.extend(found);
        } else if arg.is_dir() {
            let found: Vec<_> = sorted_children(arg)
                .into_iter()
                .filter(|p| p.is_file() && is_pdf(p))
                .collect();
            if found.is_empty() {
                bail!("{} has no PDF files", arg.display());
            }
            out.extend(found);
        } else if arg.is_file() {
            out.push(arg.clone());
        } else {
            bail!("{} does not exist", arg.display());
        }
    }
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    Ok(out)
}

// ------------------------------------------------------------- templates

pub fn stem(p: &Path) -> String {
    p.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into())
}

/// Fill `{stem}` (input name without extension), `{name}` (with it), `{n}`
/// (part number, zero padded to `width`) and `{op}` in an output template.
pub fn render_template(template: &str, input: &Path, op: &str, n: usize, width: usize) -> String {
    let name = input
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    template
        .replace("{stem}", &stem(input))
        .replace("{name}", &name)
        .replace("{op}", op)
        .replace("{n}", &format!("{n:0width$}"))
}

/// A template is a relative path; the folder comes from `--out-dir`.
pub fn check_template(template: &str) -> Result<()> {
    let p = Path::new(template);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("--template {template:?} must be a relative path without `..`; use --out-dir for the folder");
    }
    Ok(())
}

// ------------------------------------------------------------------ jobs

/// What a finished job reports.
pub struct JobOk {
    pub line: String,
    /// `compare` found differences.
    pub differs: bool,
}

pub struct Job {
    pub label: String,
    pub outputs: Vec<PathBuf>,
    pub run: Box<dyn FnOnce() -> Result<JobOk> + Send>,
}

type Slot = Option<(String, Result<JobOk>)>;

/// Run `jobs` on `threads` threads (0 = number of CPUs). With `dry_run`
/// nothing runs: the files that would be written are listed. Checks first that
/// no two jobs write one file and that no output exists (unless `overwrite`).
pub fn run_jobs(
    jobs: Vec<Job>,
    threads: usize,
    dry_run: bool,
    overwrite: bool,
) -> Result<ExitWith> {
    let mut seen: BTreeMap<&Path, &str> = BTreeMap::new();
    for j in &jobs {
        for o in &j.outputs {
            if let Some(prev) = seen.insert(o, &j.label) {
                bail!(
                    "{} would be written by both {prev} and {}; change --template",
                    o.display(),
                    j.label
                );
            }
            if o.exists() && !overwrite {
                bail!(
                    "{} already exists (use --overwrite to replace it)",
                    o.display()
                );
            }
        }
    }
    let mut lines = Vec::new();
    if dry_run {
        for j in &jobs {
            if j.outputs.is_empty() {
                lines.push(format!("would run {}", j.label));
            }
            for o in &j.outputs {
                lines.push(format!("would write {}  <- {}", o.display(), j.label));
            }
        }
        lines.push(format!("dry run: {} job(s), nothing written", jobs.len()));
        return Ok(ExitWith { code: 0, lines });
    }
    let total = jobs.len();
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        threads
    }
    .min(total.max(1));
    let mut pending: Vec<(usize, Job)> = jobs.into_iter().enumerate().collect();
    pending.reverse();
    let queue = Mutex::new(pending);
    let results: Mutex<Vec<Slot>> = Mutex::new((0..total).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let next = queue.lock().unwrap().pop();
                let Some((i, job)) = next else { break };
                let r = (job.run)();
                results.lock().unwrap()[i] = Some((job.label, r));
            });
        }
    });
    let (mut failed, mut differ) = (0, 0);
    for (label, r) in results.into_inner().unwrap().into_iter().flatten() {
        match r {
            Ok(ok) => {
                differ += usize::from(ok.differs);
                lines.push(format!("ok    {label}: {}", ok.line));
            }
            Err(e) => {
                failed += 1;
                lines.push(format!("FAIL  {label}: {e:#}"));
            }
        }
    }
    let extra = if differ > 0 {
        format!(", {differ} with differences")
    } else {
        String::new()
    };
    lines.push(format!(
        "{total} job(s): {} ok, {failed} failed{extra}",
        total - failed
    ));
    let code = if failed > 0 {
        EXIT_JOBS_FAILED
    } else if differ > 0 {
        EXIT_DIFFERENT
    } else {
        0
    };
    Ok(ExitWith { code, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match() {
        assert!(glob_match("*.pdf", "a.pdf"));
        assert!(glob_match("scan-??.pdf", "scan-01.pdf"));
        assert!(!glob_match("scan-??.pdf", "scan-1.pdf"));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(!glob_match("*.pdf", "a.txt"));
    }

    #[test]
    fn templates_are_filled_and_checked() {
        let t = render_template("{stem}-part{n}.pdf", Path::new("d/Book.pdf"), "split", 3, 2);
        assert_eq!(t, "Book-part03.pdf");
        assert!(check_template("../x.pdf").is_err());
        assert!(check_template("/abs.pdf").is_err());
        assert!(check_template("{stem}/{n}.pdf").is_ok());
    }

    #[test]
    fn inputs_expand_from_files_folders_and_globs() {
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        for f in ["b.pdf", "a.pdf", "note.txt"] {
            std::fs::write(d.path().join(f), b"x").unwrap();
        }
        std::fs::write(sub.join("c.pdf"), b"x").unwrap();
        let names = |v: Vec<PathBuf>| -> Vec<String> {
            v.iter()
                .map(|p| p.strip_prefix(d.path()).unwrap().display().to_string())
                .collect()
        };
        let dir = expand_inputs(&[d.path().to_path_buf()]).unwrap();
        assert_eq!(names(dir), vec!["a.pdf", "b.pdf"]);
        let g = expand_inputs(&[d.path().join("**/*.pdf")]).unwrap();
        assert_eq!(names(g), vec!["a.pdf", "b.pdf", "sub/c.pdf"]);
        let both = expand_inputs(&[d.path().join("b.pdf"), d.path().join("*.pdf")]).unwrap();
        assert_eq!(names(both), vec!["b.pdf", "a.pdf"]);
        assert!(expand_inputs(&[d.path().join("nope.pdf")]).is_err());
        assert!(expand_inputs(&[d.path().join("*.zip")]).is_err());
    }

    #[test]
    fn jobs_run_in_parallel_and_report_exit_codes() {
        let mk = |ok: bool, name: &str| Job {
            label: name.into(),
            outputs: vec![],
            run: Box::new(move || {
                if ok {
                    Ok(JobOk {
                        line: "fine".into(),
                        differs: false,
                    })
                } else {
                    bail!("boom")
                }
            }),
        };
        let r = run_jobs(
            vec![mk(true, "a"), mk(false, "b"), mk(true, "c")],
            3,
            false,
            false,
        )
        .unwrap();
        assert_eq!(r.code, EXIT_JOBS_FAILED);
        assert!(r.lines[0].starts_with("ok    a") && r.lines[1].starts_with("FAIL  b: boom"));
        let r = run_jobs(vec![mk(true, "a")], 0, false, false).unwrap();
        assert_eq!(r.code, 0);
        let r = run_jobs(vec![mk(false, "a")], 1, true, false).unwrap();
        assert_eq!(r.code, 0, "a dry run runs nothing");
    }
}
