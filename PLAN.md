# PumaPDF Plan

PumaPDF is a Rust + Slint PDF viewer and editor for Linux (x64, ARM64), macOS
(ARM64) and Windows (x64, ARM64), licensed AGPL-3.0-or-later.

## Decisions

- **Engine:** PDFium through `pdfium-render` for rendering, text, images,
  forms and page edits. The binary comes from
  [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries), pinned in
  `scripts/fetch_pdfium.sh` to the build matching the crate's `pdfium_XXXX`
  feature, and ships beside the executables.
- **MuPDF for redaction (stage 4):** PumaPDF is AGPL, so MuPDF's AGPL license
  is compatible. Its redaction removes text, image pixels and vector content
  under a box from the content stream, which is the hard part to write on
  PDFium. It is added only for stage 4, through the `mupdf` crate.
- **Shared code:** GlowingCatRustKit 2.6.0 (GPL-3.0-or-later, which combines
  with AGPL-3.0 under section 13 of both) provides settings, license keys,
  theme, font size, OS colors and the About, Splash, License and Settings
  dialogs. Slint is used under its GPL-3.0 option (or its royalty-free
  license).
- **Build workflows:** `ci.yml` and `release.yml` are PumaPDF's own, based
  on CompareCaracal's. The kit's reusable `rust-app-ci.yml` and
  `rust-app-release.yml` (2.5.0) cannot be used yet: they have no step to
  fetch PDFium for each target, to install clang for MuPDF, or to ship
  `libpdfium` in `Contents/Frameworks`, next to the `.exe` and in
  `/usr/lib/pumapdf`. `gui/Cargo.toml` already has the kit's
  `[package.metadata.glowingcat]` table, and `build.rs` uses the kit's
  `license_salt_file` and `windows_resources` (2.3.0).
- **AI:** any feature that sends document content to a model is optional,
  off by default, and works on a page or a selected region the user chooses.

## Stages

### 1. Viewer, PNG export, split and remove — done (0.1.0)

- `pumapdf-core`: PDFium loading and search paths, page-range parsing,
  render, PNG export, remove, extract and split, atomic save.
- `pumapdf` CLI: `info`, `png`, `split`, `extract`, `remove`.
- GUI: continuous page view rendered on a background thread, thumbnails with
  multi-select, zoom steps and Fit Width, page tools, unsaved-changes prompt,
  kit dialogs and macOS application menu.
- Packaging and workflows for all five targets; User Guide.

Known gaps: password-protected PDFs open only in the CLI; macOS "Open With"
on a cold launch needs a launcher like CompareCaracal's `launch` crate; the
app icon is a placeholder.

### 2. Text extraction, selection, images to Markdown — done

Engine and CLI done (`core/src/text.rs`, `markdown.rs`, `textbundle.rs`;
`pumapdf text` and `pumapdf markdown`). Still to do: the GUI selection,
Copy and search highlight, and the Export to Markdown menu item.

- [x] Character boxes from PDFium (`PdfPageText::chars`) drive text
  selection and Copy in the page view. Engine API: `Document::chars`,
  `lines`, `text_in_rect`, `search`, with `Rect` in PDF points. Lines are in
  reading order with two-column detection by a vertical gutter.
- [x] Export to `<name>.textbundle`: `text.md` with headings and paragraphs
  rebuilt from font size, weight and line spacing; images saved to
  `assets/` and linked in place; `info.json`. Lists, hyphenation and
  repeated header/footer removal included. The converter produces typed
  blocks (`BlockKind`), so stage 5 can add a table kind.
- Optional LLM clean-up of the Markdown: fix line wraps and hyphenation,
  reading order in columns, headings and lists, and OCR of scanned pages
  (a page with no text layer is sent as an image). Uses the AIChat settings
  the other Glowing Cat apps use. Shows a diff before applying.
  *Done so far:* `ai/` crate (pumapdf-ai: OpenAI-compatible + Anthropic chat
  with vision, `clean_markdown`, `ocr_page`, `table_to_markdown`,
  `formula_to_latex`) and `pumapdf ai-test`. GUI/CLI wiring and diff view pending.

### 3. Forms, free text and signatures — done

- [x] AcroForm fields: `Document::form_fields`, `set_field(s)`,
  `flatten_forms` in `core/src/forms.rs`. `pdfium-render`'s form API cannot
  set combo/list values or select an off radio button, and does not rebuild
  appearance streams, so this drives PDFium's form-fill events directly
  (focus, type or click, release focus). Not supported: XFA, form
  JavaScript, signing; password-protected files cannot be edited.
- [x] Free text at a position (`Document::add_text`: built-in fonts or an
  embedded TTF, size, color, multi-line) in `core/src/stamp.rs`.
- [x] Signature images: `Document::add_image` keeps PNG alpha;
  `signatures::SignatureStore` (folder of PNGs) and
  `signatures::signature_from_image` (white to transparent, crop).
- [x] CLI: `fields`, `fill`, `add-text`, `add-image`.
- [ ] GUI: field editing in the page view, click-to-place text, signature
  library dialog, placing, moving and scaling signature images.

### 4. Redaction — done

Engine (done, `redact/`, crate `pumapdf-redact`; CLI `pumapdf redact`):

- **Decision: MuPDF through the `mupdf` crate (0.8.0, bundled MuPDF 1.27.2
  C sources), in its own crate so `pumapdf-core` stays PDFium-only.** It
  builds here (macOS arm64, about 15 s). `mupdf` exposes redaction directly
  (`PdfPage::add_redact_annotation`, `apply_redactions_with_options` with
  `PdfRedactOptions`: black boxes, image pixels or removal, line art
  removed if covered, text removed), so no binding of C functions through
  `mupdf-sys` was needed. A PDFium implementation would have to rewrite text
  objects glyph by glyph and decode and repaint images; MuPDF does this in
  its content-stream filter. Only `base14-fonts` is enabled, so there is no
  JavaScript, HTML, OCR or fontconfig dependency.
- Build requirements of `mupdf-sys`: a C toolchain with `make`, and libclang
  for bindgen. x86_64 and aarch64 Linux use the Makefile through `cc`, so
  `cross` for aarch64 Linux needs `clang` and `libclang-dev` added to the
  container's `pre-build` in `Cross.toml` (done: `make`, `clang`, `libclang-dev`).
  x86_64 Windows MSVC uses `msbuild` and MuPDF's `mupdf.sln`.
- `mupdf-sys` 0.8.0 is vendored in `vendor-crates/mupdf-sys` (`[patch.crates-io]`;
  see its `PATCHES.md`) with four build-script changes: it builds in a
  space-free temp dir when `OUT_DIR` contains whitespace (the repo lives in a
  folder with spaces); it builds aarch64 Windows MSVC through the `ARM64`
  platform that `mupdf.sln` already defines; it forces `HAVE_LIBCRYPTO=no`;
  and it passes the target's `AR`/`LD` when cross compiling. Verified on
  macOS arm64 only (build with and without a space in the target dir, tests,
  clippy). The Windows ARM64 and `cross` aarch64 Linux paths are reasoned from
  the sources and untested; CI and release.yml are the first real run.
- API: `redact(bytes, &[RedactArea], &RedactOptions) -> Result<Vec<u8>>`,
  `redact_with_report` (also returns the redacted strings),
  `verify(bytes, &areas, &strings) -> Result<VerifyReport>`,
  `find_text_areas(&Document, &[strings])`, `redacted_fragments`.
- Output is a full rewrite (not incremental, garbage level 4). Sanitizing
  drops the info dictionary, XMP, page and catalog metadata and thumbnails,
  embedded files and JavaScript names, open actions and additional actions,
  annotations under an area or repeating redacted text, file attachment
  annotations, form fields under an area or holding redacted text, and
  bookmarks whose title contains redacted text.
- Limits: areas are in unrotated PDF user space; text fragments shorter than
  3 characters only match whole bookmark titles and are not searched for in
  verification; the raw-byte scan finds strings stored contiguously or in
  one TJ array, not text drawn as separate strings or glyph by glyph
  (the PDFium text check covers those); JavaScript inside
  link or widget actions is not removed unless the annotation is.

GUI (not done, the parent integrates it):

- Select text (stage 2 selection) or draw boxes; marks are shown before
  they are applied.
- Apply with `pumapdf_redact::redact`, then `verify`; fail the save if
  verification fails.
- Verification: reopen the saved file with PDFium, extract all text,
  annotations and metadata, and fail the save if any redacted string (or
  its normalized form) is still present; also render each redacted box and
  check it is solid black.

### 5. Printing, tables and formulas — done

- Printing: a PumaPDF dialog (printer, pages, copies) that sends the PDF to
  the system (`lp` on macOS and Linux, a print verb or rendered pages on
  Windows).
  - Done (engine and CLI): `core/src/print.rs` (`list_printers`, `print`,
    `print_file`), `pumapdf printers` and `pumapdf print`. macOS/Linux use
    `lpstat`/`lp` on a temporary PDF of the chosen pages; Windows renders
    pages and draws them with GDI (compile-checked only, untested on
    Windows). Still to do: the print dialog in the GUI.
- Tables to Markdown: cluster text by position, use ruling lines from path
  objects, emit pipe tables; LLM fallback for borderless tables.
  - Done (heuristic): `core/src/tables.rs` (`Document::tables`,
    `Table::to_markdown`) finds ruled grids (line and rectangle paths, merged
    cells across a missing rule), tables with rules only between header and
    body, and borderless tables (3+ rows of short cells in the same 2+
    columns; thresholds documented in the module). `markdown` writes them as
    `BlockKind::Table` (`MarkdownOptions::tables`, CLI `--no-tables`). Still to
    do: the LLM fallback for borderless tables the heuristic skips (cells with
    sentences, vertical merges, paths inside form XObjects).
- Formulas to Markdown: a vision model on a selected region, emitted as
  `$…$` or `$$…$$`.

### GUI integration of stages 2–5 — done

The main window has Select, Text, Sign and Redact tools; Edit > Copy for the
selected text; a find bar; redaction marks from boxes, the selection or all
search hits, applied to a new file that is verified before it is written;
Fill Form, Signatures, Export as Markdown (with the AI options), Print, and
the AI region tools (table, LaTeX, OCR); AI service settings in Settings.

Rotated pages: `core::view::PageTransform` maps page space to the page as
shown, so selection, marks, redaction, added text and signatures follow
`/Rotate`, and added text and images are drawn upright.

Protected PDFs: the GUI asks for the password, edits a decrypted copy, and
saves with the same password (MuPDF, AES-256). The Markdown converter and
table detection still assume unrotated text.

Open items:
- Interactive drag selection was tested through the UI test harness only, not
  with a real mouse (the screen was locked during the session).
- Windows ARM64 MuPDF build and the `cross` aarch64 Linux build are written
  but have not run in CI yet.
- Screenshots for the new user guide sections.

### 6. Platforms

Built and packaged in `release.yml` from stage 1: Linux x64 and ARM64
(`.deb`, `.rpm`, `.tar.gz`), macOS ARM64 (`.dmg`), Windows x64 and ARM64
(Inno Setup). Each stage is checked on all five before release.
