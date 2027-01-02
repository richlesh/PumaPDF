# PumaPDF

A cross-platform PDF viewer and page editor from Glowing Cat Software, built
with Rust, [Slint](https://slint.dev) and [PDFium](https://pdfium.googlesource.com/pdfium/)
(through [pdfium-render](https://github.com/ajrcarey/pdfium-render)).

Version 1.3.0. Each PDF opens in its own window, with page thumbnails, a
contact sheet, zoom and Undo/Redo for every edit.

- **Pages**: insert PDFs and images (PNG, JPEG, TIFF, JPEG 2000, and HEIC on
  macOS) by dragging them onto the thumbnails or with Pages > Import; reorder
  pages by dragging thumbnails or in the contact sheet; rotate, remove,
  extract and split pages; Pages > Reorder Pages by typing an order; merge
  PDFs into a new file with Pages > Merge PDFs; start a new document from
  scratch.
- **Interact**: a pointing-hand mode that follows links and lets you fill in
  form fields and click checkboxes and radio buttons, with Undo.
- **Text**: select with a rectangle or line by line, copy, and find.
- **OCR**: recognize the text of scanned pages with the system's engine
  (Apple Vision on macOS, Windows OCR, Tesseract on Linux) and add it as an
  invisible text layer, so scans become selectable and searchable. It runs
  in the background and tells you when it is done. Language choice, English
  by default; also `pumapdf ocr`, which can use the `tesseract` command on
  any platform (`--engine tesseract`).
- **Editing**: add text and signature images, then move, edit, cut, copy,
  paste or delete them in Select Object mode; fill in forms.
- **Redaction**: mark areas or lines of text as gray boxes (undoable), then
  apply them on save. MuPDF removes the content and PDFium checks the result.
- **Output**: print, export pages as PNG, JPEG, TIFF, HEIC or JPEG 2000
  (the last two on macOS), export the document as Markdown, and the optional
  AI tools (clean-up, tables, formulas, OCR of scans).
- **Open with**: PumaPDF is registered as a PDF app (Finder, Explorer and Linux
  file managers). PDFs dropped on its icon or on an empty window open.
- **Protected PDFs**: open with the password; saving keeps it.

The `pumapdf` command-line tool covers the page tools (`merge`, `split`,
`reorder`, `extract`, `remove`), `compare`, OCR, text and Markdown export,
forms, printing and redaction, and `pumapdf batch merge|split|reorder|ocr|compare`
for whole folders (globs, an output folder and name template, `--jobs`,
`--dry-run`, exit codes). See the [User Guide](UserGuide.textbundle/text.md)
and [PLAN.md](PLAN.md).

| Crate | Use |
|---|---|
| `pumapdf-core` | The PDF engine: loads PDFium, renders pages, exports images, edits pages and forms, adds text and images, OCR text layers |
| `pumapdf-redact` | Redaction with MuPDF and its verification; also image decoding and page reordering through MuPDF |
| `pumapdf-ai` | The optional AI service clients (OpenAI-compatible, Anthropic and Kiro CLI) |
| `pumapdf-cli` | The `pumapdf` command-line tool |
| `pumapdf-gui` | The Slint desktop app, using [GlowingCatRustKit](https://github.com/richlesh/GlowingCatRustKit) for settings, license, theme, highlight color and the About, Splash, License and Settings dialogs |
| `pumapdf-launch` | macOS only: the bundle's launcher, which passes files from Finder and the Dock to the GUI |

## Building

PumaPDF loads PDFium at run time. Fetch the pinned build once:

```bash
scripts/fetch_pdfium.sh          # host platform, into vendor/pdfium/
cargo run -p pumapdf-gui -- some.pdf
cargo run -p pumapdf-cli -- info some.pdf
```

Linux needs the Slint GUI libraries:

```bash
sudo apt-get install build-essential libclang-dev libfontconfig-dev libx11-dev libxcursor-dev \
  libxrandr-dev libxi-dev libgl1-mesa-dev libxkbcommon-dev
```

Redaction builds MuPDF from source (`vendor-crates/mupdf-sys`, a patched copy
of mupdf-sys 0.8.0; see its `PATCHES.md`), which needs a C toolchain with
`make` and libclang (for bindgen). On Windows it uses MSBuild with the newest
installed MSVC toolset and needs LLVM on `LIBCLANG_PATH`; MuPDF is built with
the static C runtime to match `+crt-static`. The first build takes a few
minutes longer.

`gui/src/license.rs` holds the license-key salt and is git-ignored. `build.rs`
writes it from the `LICENSE_SALT` environment variable, or a placeholder,
when it is missing.

## Testing

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Releases

`.github/workflows/release.yml` (shared with the other Glowing Cat Rust apps)
builds Linux x64 and ARM64 (`.deb`, `.rpm`, `.tar.gz`; ARM64 on GitHub's
`ubuntu-22.04-arm` runner), macOS ARM64 (signed
and notarized `.dmg`) and Windows x64 and ARM64 (signed Inno Setup
installer), each with its PDFium library. Run it from the Actions tab with a
version number such as `1.3.0`, or push a tag such as `1.3.0`. The secrets are the same as
CompareCaracal's: `LICENSE_SALT`, the `APPLE_*` signing and notarization
secrets, and the `AZURE_*` Trusted Signing secrets.

After changing dependencies or the PDFium version, regenerate the notices:

```bash
python3 scripts/make_notices.py
```

## License

GNU Affero General Public License v3.0 or later. See [LICENSE](LICENSE) and
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
