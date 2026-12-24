use std::{env, fs, path::Path};

use cc::windows_registry::{self, find_vs_version, VsVers};

use crate::{Result, Target};

#[derive(Default)]
pub struct Msbuild {
    cl: Vec<String>,
}

impl Msbuild {
    pub fn define(&mut self, var: &str, val: &str) {
        self.cl.push(format!("/D{var}#{val}"));
    }

    fn patch_nan(&self, build_dir: &str) -> Result<()> {
        let file_path = Path::new(build_dir).join("source/fitz/geometry.c");
        let content = fs::read_to_string(&file_path)
            .map_err(|e| format!("Failed to read geometry.c: {e}"))?;

        // work around https://developercommunity.visualstudio.com/t/NAN-is-no-longer-compile-time-constant-i/10688907
        let patched_content = content.replace("NAN", "(0.0/0.0)");

        fs::write(&file_path, patched_content)
            .map_err(|e| format!("Failed to write patched geometry.c: {e}"))?;

        Ok(())
    }

    fn remove_libresources_fonts(&self, build_dir: &str) -> Result<()> {
        let file_path = Path::new(build_dir).join("platform/win32/libresources.vcxproj");
        let content = fs::read_to_string(&file_path)
            .map_err(|e| format!("Failed to read libresources.vcxproj: {e}"))?;

        let patched: String = content
            .lines()
            .filter(|line| {
                !line.contains(r"fonts\han\")
                    && !line.contains(r"fonts\droid\")
                    && !line.contains(r"fonts\noto\")
                    && !line.contains(r"fonts\sil\")
            })
            .collect::<Vec<_>>()
            .join("\n");

        fs::write(&file_path, patched)
            .map_err(|e| format!("Failed to write patched libresources.vcxproj: {e}"))?;

        Ok(())
    }

    /// PumaPDF patch: without the `tesseract` feature, build libmupdf
    /// without OCR, as the make build does. MuPDF's solution otherwise
    /// always builds Tesseract and Leptonica, which nothing here uses.
    fn disable_ocr(&self, build_dir: &str) -> Result<()> {
        let file_path = Path::new(build_dir).join("platform/win32/libmupdf.vcxproj");
        let content = fs::read_to_string(&file_path)
            .map_err(|e| format!("Failed to read libmupdf.vcxproj: {e}"))?;

        // Without HAVE_TESSERACT and HAVE_LEPTONICA, config.h defines
        // OCR_DISABLED and the OCR code compiles to stubs.
        let mut patched = content
            .replace("HAVE_TESSERACT;", "")
            .replace("HAVE_LEPTONICA;", "");

        // Drop the project reference so msbuild does not build Tesseract.
        let start = patched
            .find(r#"<ProjectReference Include="libtesseract.vcxproj">"#)
            .ok_or("libmupdf.vcxproj has no libtesseract reference")?;
        let end = patched[start..]
            .find("</ProjectReference>")
            .map(|i| start + i + "</ProjectReference>".len())
            .ok_or("unterminated libtesseract reference in libmupdf.vcxproj")?;
        patched.replace_range(start..end, "");

        fs::write(&file_path, patched)
            .map_err(|e| format!("Failed to write patched libmupdf.vcxproj: {e}"))?;

        Ok(())
    }

    /// PumaPDF patch: with `+crt-static` (see the workspace's
    /// .cargo/config.toml) Rust links the static C runtime (/MT), so MuPDF
    /// must be compiled with it too, or the link fails with unresolved
    /// `__imp_*` CRT symbols. MuPDF's projects use /MD. A
    /// Directory.Build.targets is imported after each project's own
    /// settings, so its runtime choice wins for every project.
    fn static_crt(&self, build_dir: &str) -> Result<()> {
        let file_path = Path::new(build_dir).join("platform/win32/Directory.Build.targets");
        let targets = r#"<Project>
  <ItemDefinitionGroup Condition="'$(Configuration)'=='Debug'">
    <ClCompile>
      <RuntimeLibrary>MultiThreadedDebug</RuntimeLibrary>
    </ClCompile>
  </ItemDefinitionGroup>
  <ItemDefinitionGroup Condition="'$(Configuration)'!='Debug'">
    <ClCompile>
      <RuntimeLibrary>MultiThreaded</RuntimeLibrary>
    </ClCompile>
  </ItemDefinitionGroup>
</Project>
"#;
        fs::write(&file_path, targets)
            .map_err(|e| format!("Failed to write Directory.Build.targets: {e}"))?;
        Ok(())
    }

    pub fn build(mut self, target: &Target, build_dir: &str) -> Result<()> {
        self.cl.push("/MP".to_owned());

        self.patch_nan(build_dir)?;
        self.remove_libresources_fonts(build_dir)?;
        if !cfg!(feature = "tesseract") {
            self.disable_ocr(build_dir)?;
        }
        if env::var("CARGO_CFG_TARGET_FEATURE")
            .is_ok_and(|f| f.split(',').any(|f| f == "crt-static"))
        {
            self.static_crt(build_dir)?;
        }

        let configuration = if target.debug_profile() {
            "Debug"
        } else {
            "Release"
        };

        let platform = match &*target.arch {
            "i386" | "i586" | "i686" => "Win32",
            "x86_64" => "x64",
            // PumaPDF patch: MuPDF's platform/win32 solution has ARM64 configs.
            "aarch64" => "ARM64",
            _ => Err(format!(
                "mupdf currently only supports Win32, x64 and ARM64 with msvc\n\
                Try compiling using mingw for potential {:?} support",
                target.arch,
            ))?,
        };

        // PumaPDF patch: use the toolset of the compiler that is installed.
        // Upstream picks v143 only for a detected VS 2022 and v142 for
        // everything else, so VS 2026 gets v142, whose ARM64 compiler cannot
        // build against the Windows 11 SDK 10.0.26100: winnt.h calls
        // `_CountOneBits64`, which it lacks (actions/runner-images#11684).
        let platform_toolset = env::var("MUPDF_MSVC_PLATFORM_TOOLSET")
            .ok()
            .or_else(|| installed_toolset(&target.arch))
            .unwrap_or_else(|| {
                match find_vs_version() {
                    Ok(VsVers::Vs16) => "v142",
                    Ok(VsVers::Vs18) => "v145",
                    _ => "v143",
                }
                .to_owned()
            });
        println!("cargo:warning=mupdf-sys: building MuPDF with PlatformToolset {platform_toolset}");

        let Some(mut msbuild) = windows_registry::find(&target.arch, "msbuild.exe") else {
            Err("Could not find msbuild.exe. Do you have it installed?")?
        };
        let status = msbuild
            .args([
                r"platform\win32\mupdf.sln",
                "/target:libmupdf",
                &format!("/p:Configuration={configuration}"),
                &format!("/p:Platform={platform}"),
                &format!("/p:PlatformToolset={platform_toolset}"),
            ])
            .current_dir(build_dir)
            .env("CL", self.cl.join(" "))
            .status()
            .map_err(|e| format!("Failed to call msbuild: {e}"))?;
        if !status.success() {
            Err(match status.code() {
                Some(code) => format!("msbuild invocation failed with status {code}"),
                None => "msbuild invocation failed".to_owned(),
            })?;
        }

        if platform == "x64" || platform == "ARM64" {
            println!(
                "cargo:rustc-link-search=native={build_dir}/platform/win32/{platform}/{configuration}"
            );
        } else {
            println!("cargo:rustc-link-search=native={build_dir}/platform/win32/{configuration}");
        }

        if configuration == "Debug" {
            println!("cargo:rustc-link-lib=dylib=ucrtd");
            println!("cargo:rustc-link-lib=dylib=vcruntimed");
            println!("cargo:rustc-link-lib=dylib=msvcrtd");
        }

        println!("cargo:rustc-link-lib=dylib=libmupdf");
        println!("cargo:rustc-link-lib=dylib=libthirdparty");

        Ok(())
    }
}

/// The MSBuild platform toolset of the newest MSVC compiler for `arch`, read
/// from its install path (`...\VC\Tools\MSVC\14.44.35207\bin\...`).
fn installed_toolset(arch: &str) -> Option<String> {
    let cl = windows_registry::find_tool(arch, "cl.exe")?;
    let path = cl.path().to_string_lossy().replace('/', "\\");
    let version = path.split("\\MSVC\\").nth(1)?.split('\\').next()?;
    toolset_for_msvc(version).map(str::to_owned)
}

/// MSVC 14.2x is v142 (VS 2019), 14.3x and 14.4x are v143 (VS 2022), and
/// 14.5x is v145 (VS 2026).
fn toolset_for_msvc(version: &str) -> Option<&'static str> {
    let mut parts = version.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    match (major, minor) {
        (14, 20..=29) => Some("v142"),
        (14, 30..=49) => Some("v143"),
        (14, 50..) => Some("v145"),
        _ => None,
    }
}

