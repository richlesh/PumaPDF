# PumaPDF

A cross-platform PDF viewer and page editor from Glowing Cat Software, built
with Rust, [Slint](https://slint.dev) and [PDFium](https://pdfium.googlesource.com/pdfium/)
(through [pdfium-render](https://github.com/ajrcarey/pdfium-render)).

Version 0.1 views PDFs with thumbnails and zoom, exports pages as PNG, and
splits, extracts and removes pages. See [PLAN.md](PLAN.md) for the stages that
follow (text extraction to Markdown, forms and signatures, redaction,
printing, tables and formulas) and the [User Guide](UserGuide.textbundle/text.md).

| Crate | Use |
|---|---|
| `pumapdf-core` | The PDF engine: loads PDFium, renders pages, exports PNG, edits pages |
| `pumapdf-cli` | The `pumapdf` command-line tool |
| `pumapdf-gui` | The Slint desktop app, using [GlowingCatRustKit](https://github.com/richlesh/GlowingCatRustKit) for settings, license, theme and the About, Splash, License and Settings dialogs |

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

Redaction builds MuPDF from source (`vendor-crates/mupdf-sys`), which needs a C
toolchain with `make` and libclang (for bindgen). On Windows it uses MSBuild and
needs LLVM on `LIBCLANG_PATH`. The first build takes a few minutes longer than before.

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
builds Linux x64 and ARM64 (`.deb`, `.rpm`, `.tar.gz`), macOS ARM64 (signed
and notarized `.dmg`) and Windows x64 and ARM64 (signed Inno Setup
installer), each with its PDFium library. Run it from the Actions tab with a
version number, or push a tag such as `0.1.0`. The secrets are the same as
CompareCaracal's: `LICENSE_SALT`, the `APPLE_*` signing and notarization
secrets, and the `AZURE_*` Trusted Signing secrets.

After changing dependencies or the PDFium version, regenerate the notices:

```bash
python3 scripts/make_notices.py
```

## License

GNU Affero General Public License v3.0 or later. See [LICENSE](LICENSE) and
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
