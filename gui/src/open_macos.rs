// SPDX-License-Identifier: AGPL-3.0-or-later
//! macOS: PDFs dropped on the Dock or Finder icon of a running PumaPDF, or
//! chosen with Open With or a double click.
//!
//! On a cold launch the launcher shim collects the files and passes them to
//! the GUI as arguments (see `launch/`). A running app instead gets an
//! `application:openURLs:` message on its `NSApplication` delegate. That
//! delegate belongs to winit, which does not implement the message, so the
//! files would be ignored. This module adds the method to winit's delegate
//! class at run time. The method only queues the paths; the UI tick opens
//! them (`take_opened`).

use std::os::raw::c_char;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use objc2::ffi;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::{NSArray, NSURL};

/// Paths from open events, not yet opened.
static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The files the system asked the app to open since the last call.
pub fn take_opened() -> Vec<PathBuf> {
    std::mem::take(&mut *OPENED.lock().unwrap())
}

/// Put the paths back, when the window could not take them yet.
pub fn put_back(mut paths: Vec<PathBuf>) {
    let mut queue = OPENED.lock().unwrap();
    paths.append(&mut queue);
    *queue = paths;
}

/// Add `application:openURLs:` to the app delegate. Winit creates the delegate
/// when its event loop is built, which may be after this is called, so retry
/// for a few seconds if it is not there yet.
pub fn install() {
    install_with_retries(40);
}

fn install_with_retries(tries_left: u32) {
    if try_install() || tries_left == 0 {
        return;
    }
    slint::Timer::single_shot(Duration::from_millis(250), move || {
        install_with_retries(tries_left - 1);
    });
}

/// Returns true once the delegate answers `application:openURLs:`.
fn try_install() -> bool {
    // SAFETY: called on the main thread (the UI thread or a Slint timer). The
    // objects are used only for the duration of the call.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let delegate: *mut AnyObject = msg_send![app, delegate];
        if delegate.is_null() {
            return false;
        }
        let selector = sel!(application:openURLs:);
        let responds: bool = msg_send![delegate, respondsToSelector: selector];
        if responds {
            return true;
        }
        let class: &AnyClass = (*delegate).class();
        let imp: unsafe extern "C" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>) = open_urls;
        // SAFETY: the type encoding "v@:@@" below matches `open_urls`.
        let imp: unsafe extern "C" fn() = std::mem::transmute(imp);
        let types = c"v@:@@".as_ptr() as *const c_char;
        ffi::class_addMethod(
            class as *const AnyClass as *mut ffi::objc_class,
            selector.as_ptr(),
            Some(imp),
            types,
        )
    }
}

/// `- (void)application:(NSApplication *)app openURLs:(NSArray<NSURL *> *)urls`
unsafe extern "C" fn open_urls(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &AnyObject,
    urls: &NSArray<NSURL>,
) {
    let mut queue = OPENED.lock().unwrap();
    for i in 0..urls.count() {
        if let Some(p) = unsafe { urls.objectAtIndex(i) }.path() {
            queue.push(PathBuf::from(p.to_string()));
        }
    }
}
