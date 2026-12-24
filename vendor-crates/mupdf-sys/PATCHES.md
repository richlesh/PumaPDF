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
4. `msbuild.rs`: without the `tesseract` feature, removes `HAVE_TESSERACT` and
   `HAVE_LEPTONICA` from `platform/win32/libmupdf.vcxproj` and drops its
   `libtesseract` project reference, so the Windows build has no OCR, like the
   make build (and builds faster).
5. `msbuild.rs`: chooses the `PlatformToolset` from the newest installed MSVC
   compiler (14.2x v142, 14.3x/14.4x v143, 14.5x v145), falling back to the VS
   version and then v143. Upstream uses v143 only for a detected VS 2022 and v142
   otherwise, so on VS 2026 runners it built with v142, which cannot build ARM64
   against the Windows 11 SDK 10.0.26100 (`_CountOneBits64` in `winnt.h`,
   actions/runner-images#11684). `MUPDF_MSVC_PLATFORM_TOOLSET` still overrides,
   and the chosen toolset is printed as a build warning.
6. `msbuild.rs`: when the Rust target uses `+crt-static` (the workspace's
   `.cargo/config.toml` sets it for Windows), writes a
   `platform/win32/Directory.Build.targets` that compiles every MuPDF project
   with the static runtime (`/MT`, `/MTd` for Debug). MuPDF's projects use `/MD`,
   and mixing the two fails to link with unresolved `__imp_*` CRT symbols.
7. `mupdf/scripts/bin2coff.c` (MuPDF source): the `<label>_size` word that
   follows each embedded resource (fonts, hyphenation tables) is placed at an
   8-byte aligned offset. It used to follow the data directly, so it was often
   unaligned, and the ARM64 linker rejects the load of an unaligned 32-bit
   value (`LNK2048 ... expected to be 4 bytes aligned`, `LNK1165`).

