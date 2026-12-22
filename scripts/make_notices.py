#!/usr/bin/env python3
"""Write THIRD_PARTY_NOTICES.md: the PDFium license texts from the fetched
PDFium build, and the license of every Rust crate in the macOS, Linux and
Windows builds. Run after scripts/fetch_pdfium.sh and whenever dependencies
change."""
import json, pathlib, subprocess, sys

root = pathlib.Path(__file__).resolve().parent.parent
pdfium = next((p for p in sorted((root / "vendor/pdfium").glob("*")) if (p / "licenses").is_dir()), None)
if pdfium is None:
    sys.exit("run scripts/fetch_pdfium.sh first")

crates = {}
for target in ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]:
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--filter-platform", target], cwd=root))
    ids = {n["id"] for n in meta["resolve"]["nodes"]}
    for p in meta["packages"]:
        if p["id"] in ids and not p["name"].startswith("pumapdf"):
            crates[(p["name"], p["version"])] = p.get("license") or "see crate"

out = ["# Third-Party Notices", "",
       "PumaPDF is licensed under the GNU Affero General Public License v3.0 or later (see LICENSE).",
       "It includes the third-party software below.", "",
       "## PDFium", "",
       "PumaPDF ships the PDFium library (BSD-3-Clause), built by the pdfium-binaries project",
       "(https://github.com/bblanchon/pdfium-binaries, MIT). PDFium bundles the libraries whose",
       "licenses follow.", ""]
for f in [pdfium / "LICENSE"] + sorted((pdfium / "licenses").iterdir()):
    title = "pdfium-binaries" if f.name == "LICENSE" else f.stem
    out += [f"### {title}", "", "```text", f.read_text(errors="replace").strip(), "```", ""]
mupdf = root / "vendor-crates/mupdf-sys/mupdf"
if mupdf.is_dir():
    out += ["## MuPDF", "",
            "PumaPDF's redaction uses MuPDF (https://mupdf.com), (C) Artifex Software, Inc.,",
            "licensed under the GNU Affero General Public License v3.0 (the same license as",
            "PumaPDF; see LICENSE). The MuPDF source code PumaPDF was built from is in the",
            "PumaPDF source repository under vendor-crates/mupdf-sys. MuPDF includes the",
            "libraries whose licenses follow.", ""]
    # Libraries left out of PumaPDF's MuPDF build (features off).
    unused = {"curl", "freeglut", "leptonica", "tesseract", "zint", "zxing-cpp"}
    for lib in sorted(d for d in (mupdf / "thirdparty").iterdir() if d.name not in unused):
        files = [f for f in sorted(lib.iterdir()) if f.is_file()
                 and f.name.upper().startswith(("LICENSE", "COPYING", "LICENCE"))]
        if lib.name == "libjpeg":
            files = [f for f in [lib / "README"] if f.is_file()]
        for f in files[:1]:
            out += [f"### {lib.name}", "", "```text", f.read_text(errors="replace").strip(), "```", ""]
out += ["## Rust crates", "", "| Crate | Version | License |", "|---|---|---|"]
out += [f"| {n} | {v} | {l} |" for (n, v), l in sorted(crates.items())]
out.append("")
(root / "THIRD_PARTY_NOTICES.md").write_text("\n".join(out))
print(f"THIRD_PARTY_NOTICES.md: {len(crates)} crates")
