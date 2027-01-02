// SPDX-License-Identifier: AGPL-3.0-or-later
//! PumaPDF desktop app (Slint).
// On Windows, release builds are GUI-subsystem binaries, so launching one does
// not open a console window. Debug builds keep the console for logs.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod layout;
mod license;
mod license_mgr;
#[cfg(target_os = "macos")]
mod macos_menu;
#[cfg(target_os = "macos")]
mod open_macos;
mod render;

fn main() -> Result<(), slint::PlatformError> {
    app::run()
}
