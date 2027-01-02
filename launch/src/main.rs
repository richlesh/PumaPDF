// SPDX-License-Identifier: AGPL-3.0-or-later
//! macOS launcher shim for PumaPDF: the bundle's executable. It collects the
//! files the app was opened with (Finder "Open With", Dock drops, a double
//! click on a PDF), then runs `pumapdf-gui` with them. See
//! `glowingcat_rust_kit::launch`.

fn main() {
    glowingcat_rust_kit::launch::run("pumapdf-gui");
}
