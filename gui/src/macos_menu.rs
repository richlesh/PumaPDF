// SPDX-License-Identifier: AGPL-3.0-or-later
// Adapted from TagTiger (GPL-3.0-or-later, Glowing Cat Software).
//! macOS application-menu integration.
//!
//! On macOS the bold, leftmost menu — the *application menu* — is created and
//! owned by Slint's winit backend via the `muda` crate, not by our Slint
//! `MenuBar`. Two consequences we care about:
//!
//! 1. **Title.** muda titles the app menu (and its "About …"/"Hide …"/"Quit …"
//!    items) from `NSRunningApplication.localizedName`, i.e. the bundle's
//!    `CFBundleName`. Inside the shipped, notarized `PumaPDF.app` that is
//!    already "PumaPDF" (see `packaging/macos_bundle.sh`), so the menu reads
//!    "PumaPDF". Only an *unbundled* `cargo run` shows the raw executable name
//!    ("pumapdf-gui"); that is a dev-only cosmetic and not settable without
//!    private APIs, so we leave it.
//!
//! 2. **About action.** muda wires the app-menu "About" item to AppKit's
//!    generic `orderFrontStandardAboutPanel:`. We want it to open *our* About
//!    dialog instead. muda rebuilds the whole menu whenever a menu property
//!    changes (e.g. our Undo/Redo `enabled` bindings), so a one-shot patch is
//!    wiped out. Instead `enforce_about_override` runs each UI tick and, only
//!    when needed, re-points the app-menu About item's target/action at our
//!    handler. It's idempotent and cheap (a couple of ObjC message sends, and
//!    only a mutation when muda has just rebuilt the menu).
//!
//! The click sets an atomic flag drained by the controller (`take_about_requested`),
//! which keeps this module free of any `!Send` Slint handles — the menu action
//! and the drain both run on the main thread.

#![cfg(target_os = "macos")]

use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{msg_send, msg_send_id, mutability, sel, ClassType, DeclaredClass};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSString};

/// Set by our "About" action; polled/cleared by the controller which then shows
/// the About dialog.
static ABOUT_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Set by our "Settings…" app-menu item (macOS puts Settings in the app menu).
static SETTINGS_REQUESTED: AtomicBool = AtomicBool::new(false);
/// Set by the app-menu "Quit" item (Cmd+Q), which we take over from AppKit's
/// `terminate:` so unsaved documents can be saved first.
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

/// True if the app-menu Quit item has been chosen since the last check.
pub fn take_quit_requested() -> bool {
    QUIT_REQUESTED.swap(false, Ordering::Relaxed)
}

/// True if the native About item has been chosen since the last check (clears
/// the flag). Called from the UI event loop (see app.rs `tick`).
pub fn take_about_requested() -> bool {
    ABOUT_REQUESTED.swap(false, Ordering::Relaxed)
}

/// True if the app-menu Settings item has been chosen since the last check.
pub fn take_settings_requested() -> bool {
    SETTINGS_REQUESTED.swap(false, Ordering::Relaxed)
}

// A process-lifetime Objective-C object that receives the About/Settings actions.
objc2::declare_class!(
    struct MenuTarget;

    unsafe impl ClassType for MenuTarget {
        type Super = NSObject;
        type Mutability = mutability::InteriorMutable;
        const NAME: &'static str = "PumaPDFMenuTarget";
    }

    impl DeclaredClass for MenuTarget {}

    unsafe impl MenuTarget {
        #[method(pumaAbout:)]
        unsafe fn puma_about(&self, _sender: *mut AnyObject) {
            ABOUT_REQUESTED.store(true, Ordering::Relaxed);
        }

        #[method(pumaSettings:)]
        unsafe fn puma_settings(&self, _sender: *mut AnyObject) {
            SETTINGS_REQUESTED.store(true, Ordering::Relaxed);
        }

        #[method(pumaQuit:)]
        unsafe fn puma_quit(&self, _sender: *mut AnyObject) {
            QUIT_REQUESTED.store(true, Ordering::Relaxed);
        }
    }
);

thread_local! {
    /// Our shared action target, created lazily on the main thread.
    static TARGET: Retained<MenuTarget> =
        unsafe { msg_send_id![MenuTarget::alloc(), init] };
}

/// Keep the app-menu customizations in place (idempotent, safe every UI tick):
///   1. Re-point the "About" item at our dialog.
///   2. Insert a "Settings…" item (Cmd+,) right after About, per macOS
///      convention. muda rebuilds the menu on property changes, so we re-apply
///      whenever our items are missing.
pub fn enforce_app_menu() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    unsafe {
        let app = NSApplication::sharedApplication(mtm);
        let Some(main_menu): Option<Retained<NSMenu>> = app.mainMenu() else {
            return;
        };
        if main_menu.numberOfItems() == 0 {
            return;
        }
        let Some(app_item) = main_menu.itemAtIndex(0) else {
            return;
        };
        let Some(app_menu): Option<Retained<NSMenu>> = app_item.submenu() else {
            return;
        };
        if app_menu.numberOfItems() == 0 {
            return;
        }
        // muda lays the app menu out as [About, sep, Services, …].
        let Some(about_item) = app_menu.itemAtIndex(0) else {
            return;
        };

        let about_sel: Sel = sel!(pumaAbout:);
        let settings_sel: Sel = sel!(pumaSettings:);
        let quit_sel: Sel = sel!(pumaQuit:);
        let terminate_sel: Sel = sel!(terminate:);

        // The Quit item (AppKit's terminate:), wherever muda put it.
        let quit_item = (0..app_menu.numberOfItems())
            .filter_map(|i| app_menu.itemAtIndex(i))
            .find(|it| {
                let a: Sel = msg_send![it, action];
                a == terminate_sel || a == quit_sel
            });
        let quit_ok = quit_item.as_ref().map_or(true, |it| {
            let a: Sel = msg_send![it, action];
            a == quit_sel
        });

        let about_action: Sel = msg_send![&about_item, action];
        let about_ok = about_action == about_sel;

        // Is our Settings item already present at index 1?
        let settings_present = if app_menu.numberOfItems() > 1 {
            if let Some(it) = app_menu.itemAtIndex(1) {
                let a: Sel = msg_send![&it, action];
                a == settings_sel
            } else {
                false
            }
        } else {
            false
        };

        if about_ok && settings_present && quit_ok {
            return; // Nothing to do since muda's last rebuild.
        }

        TARGET.with(|target| {
            let target_obj: &AnyObject = target;

            if !about_ok {
                let _: () = msg_send![&about_item, setTarget: target_obj];
                let _: () = msg_send![&about_item, setAction: about_sel];
            }

            if let (false, Some(item)) = (quit_ok, quit_item.as_ref()) {
                let _: () = msg_send![item, setTarget: target_obj];
                let _: () = msg_send![item, setAction: quit_sel];
            }

            if !settings_present {
                // Build "Settings…" (Cmd+,) and insert it right after About,
                // followed by a separator, matching macOS conventions.
                let title = NSString::from_str("Settings…");
                let key = NSString::from_str(",");
                let item: Retained<NSMenuItem> = {
                    let alloc = mtm.alloc::<NSMenuItem>();
                    msg_send_id![
                        alloc,
                        initWithTitle: &*title,
                        action: settings_sel,
                        keyEquivalent: &*key,
                    ]
                };
                let _: () = msg_send![&item, setTarget: target_obj];
                app_menu.insertItem_atIndex(&item, 1);
                let sep = NSMenuItem::separatorItem(mtm);
                app_menu.insertItem_atIndex(&sep, 2);
            }
        });
    }
}
