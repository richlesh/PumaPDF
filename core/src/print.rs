// SPDX-License-Identifier: AGPL-3.0-or-later
//! Printing. macOS and Linux hand a temporary PDF of the chosen pages to
//! CUPS (`lp`); Windows renders each page and draws it through GDI.

use crate::{Document, Error, Result};

/// A printer the system knows about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printer {
    pub name: String,
    pub is_default: bool,
}

/// Two-sided printing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Duplex {
    #[default]
    Off,
    /// Flip on the long edge (portrait books).
    LongEdge,
    /// Flip on the short edge (calendars, notepads).
    ShortEdge,
}

/// What to print and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintJob {
    /// Printer name; `None` is the system default.
    pub printer: Option<String>,
    /// Zero-based pages in print order; empty means every page.
    pub pages: Vec<usize>,
    /// Number of copies, at least 1.
    pub copies: u32,
    pub duplex: Duplex,
    /// `false` prints in grayscale.
    pub color: bool,
    /// Scale each page to the printable area instead of printing it at
    /// actual size.
    pub fit_to_page: bool,
    /// Job name shown in the print queue.
    pub title: String,
}

impl Default for PrintJob {
    fn default() -> Self {
        Self {
            printer: None,
            pages: Vec::new(),
            copies: 1,
            duplex: Duplex::Off,
            color: true,
            fit_to_page: true,
            title: "PumaPDF".into(),
        }
    }
}

/// The printers on this computer, with the default one flagged.
pub fn list_printers() -> Result<Vec<Printer>> {
    imp::list_printers()
}

/// Print an open document. Nothing is printed if the job is invalid.
pub fn print(doc: &Document, job: &PrintJob) -> Result<()> {
    if job.copies == 0 {
        return Err(Error::Print("copies must be at least 1".into()));
    }
    imp::print(doc, job)
}

/// Open the PDF at `path` and print it.
pub fn print_file(
    path: impl AsRef<std::path::Path>,
    password: Option<&str>,
    job: &PrintJob,
) -> Result<()> {
    print(&Document::open_with_password(path, password)?, job)
}

/// `lp` arguments for `job` printing the file at `file`.
#[cfg_attr(windows, allow(dead_code))]
fn lp_args(job: &PrintJob, file: &str) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut opt = |s: &str| {
        a.push("-o".into());
        a.push(s.into());
    };
    opt(match job.duplex {
        Duplex::Off => "sides=one-sided",
        Duplex::LongEdge => "sides=two-sided-long-edge",
        Duplex::ShortEdge => "sides=two-sided-short-edge",
    });
    if !job.color {
        opt("print-color-mode=monochrome");
    }
    opt(if job.fit_to_page {
        "fit-to-page"
    } else {
        "print-scaling=none"
    });
    if let Some(p) = job.printer.as_deref().filter(|p| !p.is_empty()) {
        a.extend(["-d".into(), p.into()]);
    }
    a.extend(["-n".into(), job.copies.to_string()]);
    if !job.title.is_empty() {
        a.extend(["-t".into(), job.title.clone()]);
    }
    a.push(file.into());
    a
}

/// Printers from `lpstat -e` (one name per line) and `lpstat -d`
/// ("system default destination: NAME"). Blank lines and duplicates are
/// dropped; a default that `-e` did not list is still included.
#[cfg_attr(windows, allow(dead_code))]
fn parse_lpstat(list: &str, default: &str) -> Vec<Printer> {
    let default_name = default
        .lines()
        .find_map(|l| l.split_once(':').filter(|(k, _)| k.contains("default")))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty());
    let mut names: Vec<&str> = Vec::new();
    for n in list.lines().map(str::trim).chain(default_name) {
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    }
    names
        .into_iter()
        .map(|n| Printer {
            name: n.into(),
            is_default: Some(n) == default_name,
        })
        .collect()
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::process::Command;

    fn run(program: &str, args: &[String]) -> Result<std::process::Output> {
        Command::new(program).args(args).output().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::Print(format!("`{program}` was not found; CUPS is not installed"))
            } else {
                Error::Io(e)
            }
        })
    }

    pub fn list_printers() -> Result<Vec<Printer>> {
        // A non-zero exit with no output is how lpstat says "no printers"
        // (or that the scheduler is not running), so it is an empty list.
        let text = |args: &[&str]| -> Result<String> {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            Ok(String::from_utf8_lossy(&run("lpstat", &args)?.stdout).into_owned())
        };
        Ok(parse_lpstat(&text(&["-e"])?, &text(&["-d"])?))
    }

    pub fn print(doc: &Document, job: &PrintJob) -> Result<()> {
        let pages: Vec<usize> = if job.pages.is_empty() {
            (0..doc.page_count()).collect()
        } else {
            job.pages.clone()
        };
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("job.pdf");
        doc.extract_pages(&pages)?.save(&file)?;
        let out = run("lp", &lp_args(job, &file.to_string_lossy()))?;
        // `dir` removes the temporary PDF when it drops, on every path.
        if out.status.success() {
            return Ok(());
        }
        let mut msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if msg.is_empty() {
            msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        }
        if msg.is_empty() {
            msg = format!("lp exited with {}", out.status);
        }
        Err(Error::Print(msg))
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Graphics::Printing::*;
    use windows::Win32::Storage::Xps::{AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW};

    /// Rendering resolution cap, to bound memory on 1200 dpi printers.
    const MAX_DPI: i32 = 600;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn err(e: windows::core::Error) -> Error {
        Error::Print(e.to_string())
    }

    pub fn list_printers() -> Result<Vec<Printer>> {
        let (mut needed, mut count) = (0u32, 0u32);
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        // The first call only reports the buffer size (it "fails" with
        // ERROR_INSUFFICIENT_BUFFER).
        unsafe {
            let _ = EnumPrintersW(flags, PCWSTR::null(), 4, None, &mut needed, &mut count);
        }
        let mut buf = vec![0u8; needed as usize];
        if needed > 0 {
            unsafe {
                EnumPrintersW(
                    flags,
                    PCWSTR::null(),
                    4,
                    Some(&mut buf),
                    &mut needed,
                    &mut count,
                )
            }
            .map_err(err)?;
        }
        let mut default = [0u16; 512];
        let mut len = default.len() as u32;
        let default = if unsafe { GetDefaultPrinterW(Some(PWSTR(default.as_mut_ptr())), &mut len) }
            .as_bool()
        {
            String::from_utf16_lossy(&default[..(len as usize).saturating_sub(1)])
        } else {
            String::new()
        };
        // SAFETY: Windows filled `buf` with `count` PRINTER_INFO_4W records.
        let infos = unsafe {
            std::slice::from_raw_parts(buf.as_ptr() as *const PRINTER_INFO_4W, count as usize)
        };
        Ok(infos
            .iter()
            .filter_map(|i| unsafe { i.pPrinterName.to_string().ok() })
            .map(|name| Printer {
                is_default: name == default,
                name,
            })
            .collect())
    }

    /// The printer's default DEVMODE with duplex and color applied.
    fn devmode(name: &[u16], job: &PrintJob) -> Result<Vec<u8>> {
        unsafe {
            let mut h = PRINTER_HANDLE::default();
            OpenPrinterW(PCWSTR(name.as_ptr()), &mut h, None).map_err(err)?;
            let size = DocumentPropertiesW(None, h, PCWSTR(name.as_ptr()), None, None, 0);
            let mut buf = vec![0u8; size.max(0) as usize];
            let dm = buf.as_mut_ptr() as *mut DEVMODEW;
            let r = DocumentPropertiesW(
                None,
                h,
                PCWSTR(name.as_ptr()),
                Some(dm),
                None,
                DM_OUT_BUFFER.0,
            );
            let _ = ClosePrinter(h);
            if r < 0 || buf.is_empty() {
                return Err(Error::Print("could not read the printer settings".into()));
            }
            let d = &mut *dm;
            d.dmFields |= DM_DUPLEX | DM_COLOR;
            d.dmDuplex = match job.duplex {
                Duplex::Off => DMDUP_SIMPLEX,
                Duplex::LongEdge => DMDUP_VERTICAL,
                Duplex::ShortEdge => DMDUP_HORIZONTAL,
            };
            d.dmColor = if job.color {
                DMCOLOR_COLOR
            } else {
                DMCOLOR_MONOCHROME
            };
            Ok(buf)
        }
    }

    pub fn print(doc: &Document, job: &PrintJob) -> Result<()> {
        let name = match job.printer.as_deref().filter(|p| !p.is_empty()) {
            Some(p) => p.to_string(),
            None => list_printers()?
                .into_iter()
                .find(|p| p.is_default)
                .map(|p| p.name)
                .ok_or_else(|| Error::Print("no default printer".into()))?,
        };
        let pages: Vec<usize> = if job.pages.is_empty() {
            (0..doc.page_count()).collect()
        } else {
            job.pages.clone()
        };
        let name_w = wide(&name);
        let dm = devmode(&name_w, job)?;
        let hdc = unsafe {
            CreateDCW(
                windows::core::w!("WINSPOOL"),
                PCWSTR(name_w.as_ptr()),
                PCWSTR::null(),
                Some(dm.as_ptr() as *const DEVMODEW),
            )
        };
        if hdc.is_invalid() {
            return Err(Error::Print(format!("cannot open printer {name}")));
        }
        let result = draw(doc, job, hdc, &pages);
        unsafe {
            let _ = DeleteDC(hdc);
        }
        result
    }

    /// One print job: every page `copies` times, collated.
    fn draw(doc: &Document, job: &PrintJob, hdc: HDC, pages: &[usize]) -> Result<()> {
        let dpi = unsafe { GetDeviceCaps(Some(hdc), LOGPIXELSX) }.clamp(72, MAX_DPI);
        let (area_w, area_h) = unsafe {
            (
                GetDeviceCaps(Some(hdc), HORZRES),
                GetDeviceCaps(Some(hdc), VERTRES),
            )
        };
        let title = wide(&job.title);
        let info = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR(title.as_ptr()),
            ..Default::default()
        };
        if unsafe { StartDocW(hdc, &info) } <= 0 {
            return Err(Error::Print("the printer refused the job".into()));
        }
        let mut result = Ok(());
        'copies: for _ in 0..job.copies {
            for &page in pages {
                result = draw_page(doc, job, hdc, page, dpi as f32, (area_w, area_h));
                if result.is_err() {
                    break 'copies;
                }
            }
        }
        unsafe {
            if result.is_ok() {
                EndDoc(hdc);
            } else {
                let _ = AbortDoc(hdc);
            }
        }
        result
    }

    fn draw_page(
        doc: &Document,
        job: &PrintJob,
        hdc: HDC,
        page: usize,
        dpi: f32,
        (area_w, area_h): (i32, i32),
    ) -> Result<()> {
        let img = doc.render_dpi(page, dpi)?;
        let (w, h) = (img.width() as i32, img.height() as i32);
        // GDI wants BGRA.
        let mut px = img.into_raw();
        px.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        let scale = if job.fit_to_page {
            (area_w as f32 / w as f32).min(area_h as f32 / h as f32)
        } else {
            1.0
        };
        let (dw, dh) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            if StartPage(hdc) <= 0 {
                return Err(Error::Print("StartPage failed".into()));
            }
            let _ = SetStretchBltMode(hdc, HALFTONE);
            let copied = StretchDIBits(
                hdc,
                (area_w - dw).max(0) / 2,
                (area_h - dh).max(0) / 2,
                dw,
                dh,
                0,
                0,
                w,
                h,
                Some(px.as_ptr() as *const _),
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if EndPage(hdc) <= 0 || copied == 0 {
                return Err(Error::Print(format!("could not print page {}", page + 1)));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn lp_args_for_defaults() {
        assert_eq!(
            lp_args(&PrintJob::default(), "/t/a.pdf"),
            s(&[
                "-o",
                "sides=one-sided",
                "-o",
                "fit-to-page",
                "-n",
                "1",
                "-t",
                "PumaPDF",
                "/t/a.pdf"
            ])
        );
    }

    #[test]
    fn lp_args_for_every_option() {
        let job = PrintJob {
            printer: Some("Office Laser".into()),
            pages: vec![0],
            copies: 3,
            duplex: Duplex::ShortEdge,
            color: false,
            fit_to_page: false,
            title: "Q3 report".into(),
        };
        assert_eq!(
            lp_args(&job, "/t/a.pdf"),
            s(&[
                "-o",
                "sides=two-sided-short-edge",
                "-o",
                "print-color-mode=monochrome",
                "-o",
                "print-scaling=none",
                "-d",
                "Office Laser",
                "-n",
                "3",
                "-t",
                "Q3 report",
                "/t/a.pdf"
            ])
        );
        let long = PrintJob {
            duplex: Duplex::LongEdge,
            title: String::new(),
            printer: Some(String::new()),
            ..PrintJob::default()
        };
        let a = lp_args(&long, "f");
        assert!(a.contains(&"sides=two-sided-long-edge".to_string()));
        assert!(!a.contains(&"-d".to_string()) && !a.contains(&"-t".to_string()));
    }

    #[test]
    fn lpstat_lists_names_and_marks_the_default() {
        let got = parse_lpstat(
            "Brother_HL\n\n  Office_Laser \nBrother_HL\n",
            "system default destination: Office_Laser\n",
        );
        assert_eq!(
            got,
            vec![
                Printer {
                    name: "Brother_HL".into(),
                    is_default: false
                },
                Printer {
                    name: "Office_Laser".into(),
                    is_default: true
                },
            ]
        );
    }

    #[test]
    fn lpstat_handles_no_default_and_no_printers() {
        let got = parse_lpstat("A\n", "no system default destination\n");
        assert_eq!(got.len(), 1);
        assert!(!got[0].is_default);
        assert!(parse_lpstat("", "").is_empty());
        // A default that -e did not list is still offered.
        let got = parse_lpstat("", "system default destination: Solo\n");
        assert_eq!(got[0].name, "Solo");
        assert!(got[0].is_default);
    }

    #[test]
    fn zero_copies_is_refused_before_anything_is_sent() {
        let doc = crate::document::testing::numbered_pdf(1);
        let job = PrintJob {
            copies: 0,
            ..PrintJob::default()
        };
        assert!(matches!(print(&doc, &job), Err(Error::Print(_))));
    }
}
