# PumaPDF patches to mupdf-sys 0.8.0

Upstream: https://crates.io/crates/mupdf-sys/0.8.0 (AGPL-3.0, MuPDF 1.27.2 bundled).
Drop this directory and the `[patch.crates-io]` entry once upstream carries both fixes.

1. `build.rs`: `build_dir_for()` builds in `$TMPDIR/mupdf-sys-<hash>` when
   `OUT_DIR/build` contains whitespace (MuPDF's Makefile breaks on spaces).
2. `msbuild.rs`: maps `aarch64` to the `ARM64` platform of MuPDF's
   `platform/win32/mupdf.sln` and adds `platform/win32/ARM64/<config>` to the link search path.
3. `make.rs`: forces `HAVE_LIBCRYPTO=no` (Makerules otherwise links a host libcrypto
   found by pkg-config, which nothing links at the end), and when cross compiling
   passes `AR` (from cc-rs) and `LD` (compiler name with `gcc` -> `ld`) so font
   objects (`ld -r -b binary`) are built for the target, not the host.
