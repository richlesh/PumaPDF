//! Build script for the GUI binary, using GlowingCatRustKit's helpers.

fn main() {
    // The Slint UI with the kit's library (`@glowingcat/…`); debug builds keep
    // element debug info so the UI tests can find elements by label.
    glowingcat_rust_kit_build::compile_slint("ui/app.slint");
    // The git-ignored license-salt file, from LICENSE_SALT when it is missing.
    glowingcat_rust_kit_build::license_salt_file("src/license.rs");
    // Windows: icon and version info in the executable (no-op elsewhere).
    glowingcat_rust_kit_build::windows_resources("PumaPDF", "src/resources/app_icon.ico");
}
