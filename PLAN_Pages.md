# PLAN_Pages: PumaPDF 1.2.0 (merge, split, reorder, OCR, compare, batch)

## Goal (user's requirements, verbatim intent)
Add merge, split and reorder pages, OCR, compare PDFs, and batch operations
(merge, split, reorder, OCR, compare) from the CLI. CLI: `pumapdf merge/split/reorder/ocr/compare`
plus batch mode taking globs/folders and an output dir/template, with `--jobs`
parallelism, dry-run and clear exit codes. GUI entries where analogous page tools
exist (at least minimal wiring for merge/split/reorder). OCR via tesseract
CLI/lib if present (detect, install hint if missing), searchable PDF with an
invisible text layer; reuse existing OCR. Compare: per-page text diff plus
optional visual diff (render both, pixel diff) with a report. Core functions
with unit tests. Bump 1.1.2 -> 1.2.0. Small generated test PDFs in tests.
Do not touch the user's untracked demo files in the main checkout.

## Current state (found)
- Rust workspace, crates: core (PDFium via `pdfium-render` 0.9.8, pdfium_8179),
  ai, redact (MuPDF via vendored `vendor-crates/mupdf-sys`), cli (`pumapdf`,
  clap derive), gui (Slint). Version 1.1.2 in workspace Cargo.toml, Cargo.lock,
  THIRD_PARTY_NOTICES.md. `vendor/pdfium` is git-ignored (pdfium binary, set
  `PUMAPDF_PDFIUM_DIR` in a worktree).
- Already present: `Document::{insert_document, extract_pages, split, remove_pages}`,
  `pumapdf split/extract/remove`, page-range parsing, **OCR** in `core/src/ocr.rs`
  (macOS Vision, Windows OCR, Linux tesseract CLI; invisible text layer
  `add_text_layer`) and `pumapdf ocr`, GUI OCR tool, GUI Extract/Remove dialogs
  and drag-drop insert of files.
- Missing: merge command, reorder, compare, batch, tesseract on macOS/Windows
  as an explicit engine, GUI merge/split/reorder entries.

## Design decisions
- No new dependencies (offline/vendored build stays intact). Text diff is a
  small in-house LCS line diff; visual diff uses the existing `image` crate and
  `Document::render`.
- New core modules: `merge.rs` (merge, reorder helpers incl. `parse_order`),
  `compare.rs` (text + visual diff, report as text and JSON). OCR: reuse; add an
  `Engine` choice (`system` default, `tesseract` forced) so tesseract is usable on
  macOS/Windows, and `ocr::tesseract_status()` detection with install hint.
- Alternatives rejected: a `diff` crate (new dep); lopdf for merge (second PDF
  engine; PDFium page copy already does it).
- CLI: new `Merge`, `Reorder`, `Compare` subcommands; `Split`, `Ocr` kept.
  Batch: `pumapdf batch <op> <inputs...> --out-dir D [--template "{stem}-{op}.pdf"] --jobs N --dry-run`
  where inputs are files, folders (*.pdf) or globs (in-house simple glob, no new
  dep; shell usually expands). Exit codes: 0 ok, 1 error, 2 usage (clap),
  3 partial failure in batch, 4 files differ (compare).
- GUI: Edit/Pages menu items: Merge PDFs… (append), Split… , Reorder Pages… with
  minimal dialogs reusing the range dialog where possible.

## Tasks
- [x] Plan committed
- [x] core: merge + reorder + tests
- [x] core: compare (text diff, visual diff, report) + tests
- [x] core/ocr: engine selection, tesseract detection/hint + tests
- [x] cli: merge, reorder, compare, ocr --engine
- [x] cli: batch (inputs expansion, template, jobs, dry-run, exit codes) + tests
- [x] gui: Pages > Reorder Pages…, Merge PDFs into New File… (Split and drag-reorder already existed)
- [x] docs: README + UserGuide
- [x] version bump 1.2.0 (own commit)
- [x] build, clippy, tests; final PLAN copied back

## Verification
`PUMAPDF_PDFIUM_DIR=<repo>/vendor/pdfium/mac-arm64 cargo test --workspace`, clippy,
manual CLI runs on generated PDFs, tesseract (/opt/homebrew/bin) present here.

## Risks
- PDFium is not thread safe per se (`thread_safe` feature serializes calls), so
  `--jobs` gives limited speedup on page ops; OCR (external process) benefits.
- GUI cannot be exercised interactively; compile + existing UI test harness only.

## Restart notes
- Worktree: $KIROCREW_SCRATCH/pp-120 (/Users/rich/.kiro/crew/scratch/8c91e018/pp-120), branch `1.2.0`, base main (e65974f).
- Build: `export PUMAPDF_PDFIUM_DIR="$GC/PumaPDF/vendor/pdfium/mac-arm64"; cargo build -p pumapdf-cli`

## Outcome
- Done: core `merge.rs` (merge, reordered, parse_order), `compare.rs` (line diff,
  pixel diff, text/JSON report), `ocr::tesseract` + `Engine` (tesseract on every
  platform, detection, install hint); CLI `merge`, `reorder`, `compare`,
  `ocr --engine`, `batch merge|split|reorder|ocr|compare`; GUI menu items;
  docs; version 1.2.0. Files: cli/src/jobs.rs, cli/src/ops.rs.
- Exit codes: 0 ok, 1 error, 2 usage, 3 batch job failed, 4 compare differs.
- Untested: Windows/Linux builds, Windows tesseract path, GUI merge dialog
  (native file dialogs; only reorder is covered by the UI harness).
- Notes: `tempfile` is now a normal core dependency on Windows too (needed by
  the tesseract path); merge/reorder drop bookmarks and document properties
  (PDFium page copy).
