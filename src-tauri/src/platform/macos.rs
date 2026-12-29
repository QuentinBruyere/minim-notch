//! macOS: the notch window sits above the menu bar, on every space, and lets
//! the mouse through outside the visible shapes.
//!
//! Two things differ from Windows:
//! - A window cannot be cut to the shapes, so it ignores the mouse unless the
//!   cursor is over one of them (`follow_cursor`).
//! - WebKit gives no hover to the page of a window without the keyboard focus,
//!   which the notch never has: the front gets the cursor's position
//!   ("cursor") and works the hover out itself (src/lib/cursor.ts).

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::Duration;

use block2::RcBlock;
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSEvent, NSEventMask, NSRunningApplication,
    NSScreen, NSWindow, NSWindowCollectionBehavior, NSWorkspace,
};
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CGRect};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::NSProcessInfo;
use tauri::{ActivationPolicy, AppHandle, Emitter, Manager, WebviewWindow};

use super::Shape;
use crate::NOTCH_LABEL;
use crate::placement::Area;

/// Above the menu bar (24) and its extras (25), below menus (101).
const LEVEL: isize = 27;

/// How often the cursor is read while it is over a shape: events may stop
/// reaching us there.
const FOLLOW_EVERY: Duration = Duration::from_millis(30);

static APP: OnceLock<AppHandle> = OnceLock::new();

/// Visible shapes in logical pixels from the window's top left corner:
/// x, y, width, height.
static SHAPES: Mutex<Vec<[f64; 4]>> = Mutex::new(Vec::new());
/// The cursor is over a shape: the window takes the mouse.
static INSIDE: AtomicBool = AtomicBool::new(false);
static FOLLOWING: AtomicBool = AtomicBool::new(false);
/// Last position sent to the front.
static SENT: Mutex<Option<[f64; 2]>> = Mutex::new(None);

/// Whoever had the keyboard before `bring_to_front`: a process id.
static PREVIOUS: Mutex<Option<i32>> = Mutex::new(None);

/// Runs `f` with the native window, on the main thread as AppKit requires.
fn with_window(
    window: &WebviewWindow,
    f: impl FnOnce(&NSWindow, &AppHandle) + Send + 'static,
) -> tauri::Result<()> {
    let target = window.clone();
    window.run_on_main_thread(move || match target.ns_window() {
        // Alive as long as `target`.
        Ok(ns) if !ns.is_null() => f(unsafe { &*ns.cast::<NSWindow>() }, target.app_handle()),
        _ => log::warn!("no native window"),
    })
}

/// Once, at launch.
pub fn setup(notch: &WebviewWindow) -> tauri::Result<()> {
    let app = notch.app_handle();
    let _ = APP.set(app.clone());
    // No Dock icon nor menu bar of its own: the menu bar icon is enough.
    app.set_activation_policy(ActivationPolicy::Accessory)?;
    with_window(notch, |ns, _| {
        ns.setIgnoresMouseEvents(true);
        // A click must not activate the app, which would take the keyboard
        // from the user's. Only panels can say so publicly; this is what they
        // call. Without it, clicks still work but take the focus.
        let prevents = sel!(_setPreventsActivation:);
        let known: bool = unsafe { msg_send![ns, respondsToSelector: prevents] };
        if known {
            let _: () = unsafe { msg_send![ns, _setPreventsActivation: true] };
        } else {
            log::warn!("clicks on the notch may take the focus on this macOS");
        }
        watch_cursor();
    })
}

/// Mouse moves over other apps (global monitor, no permission needed for the
/// mouse) and over ours (local one). Kept for the app's whole life.
fn watch_cursor() {
    let mask = NSEventMask::MouseMoved | NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp;
    let elsewhere = RcBlock::new(|_: NonNull<NSEvent>| cursor_moved());
    let here = RcBlock::new(|event: NonNull<NSEvent>| {
        cursor_moved();
        event.as_ptr()
    });
    let global = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &elsewhere);
    let local = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &here) };
    if global.is_none() || local.is_none() {
        log::error!("cannot follow the mouse: the notch will not open on hover");
    }
    std::mem::forget((global, local));
}

fn cursor_moved() {
    if let Some(window) = APP
        .get()
        .and_then(|app| app.get_webview_window(NOTCH_LABEL))
        && let Err(e) = with_window(&window, follow_cursor)
    {
        log::warn!("cannot follow the cursor: {e}");
    }
}

fn contains(shapes: &[[f64; 4]], [x, y]: [f64; 2]) -> bool {
    shapes
        .iter()
        .any(|[left, top, w, h]| x >= *left && x < left + w && y >= *top && y < top + h)
}

/// Gives the mouse to the notch while the cursor is over a shape, to the
/// windows below otherwise, and tells the front where the cursor is.
fn follow_cursor(ns: &NSWindow, app: &AppHandle) {
    // A press belongs to where it started (a slider, a drag) until released.
    if NSEvent::pressedMouseButtons() != 0 {
        return;
    }
    // From the window's bottom left corner.
    let cursor = ns.mouseLocationOutsideOfEventStream();
    let at = [cursor.x, ns.frame().size.height - cursor.y];
    let inside = ns.isVisible() && contains(&SHAPES.lock().unwrap(), at);
    if INSIDE.swap(inside, Ordering::Relaxed) != inside {
        ns.setIgnoresMouseEvents(!inside);
    }
    let now = inside.then_some(at);
    let before = std::mem::replace(&mut *SENT.lock().unwrap(), now);
    if before != now {
        let _ = app.emit_to(NOTCH_LABEL, "cursor", now);
    }
    if inside && !FOLLOWING.swap(true, Ordering::Relaxed) {
        std::thread::spawn(|| {
            while INSIDE.load(Ordering::Relaxed) {
                std::thread::sleep(FOLLOW_EVERY);
                cursor_moved();
            }
            FOLLOWING.store(false, Ordering::Relaxed);
        });
    }
}

/// The window keeps its size; only the shapes take the mouse.
pub fn restrict_to_shapes(
    window: &WebviewWindow,
    _edge: crate::placement::Edge,
    shapes: &[Shape],
) -> tauri::Result<()> {
    let scale = window.scale_factor()?;
    let logical = |v: i32| f64::from(v) / scale;
    *SHAPES.lock().unwrap() = shapes
        .iter()
        .map(|s| [s.x, s.y, s.width, s.height].map(logical))
        .collect();
    // A shape may have come or gone under a still cursor.
    with_window(window, follow_cursor)
}

/// Above everything, on every space, fullscreen ones included. Called again
/// every second: only touches what changed.
pub fn prepare_overlay(window: &WebviewWindow) -> tauri::Result<()> {
    with_window(window, |ns, _| {
        let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary;
        if ns.level() != LEVEL {
            ns.setLevel(LEVEL);
        }
        if ns.collectionBehavior() != behavior {
            ns.setCollectionBehavior(behavior);
        }
    })
}

/// Gives the keyboard to a window (the settings, or the notch while the user
/// types in it) and remembers who had it.
pub fn bring_to_front(window: &WebviewWindow) -> tauri::Result<()> {
    *PREVIOUS.lock().unwrap() = frontmost().map(|app| app.processIdentifier());
    window.set_focus()
}

/// Gives the keyboard back to whoever had it before `bring_to_front`.
pub fn give_back_foreground() {
    let Some(pid) = PREVIOUS.lock().unwrap().take() else {
        return;
    };
    let Some(app) = APP.get() else { return };
    let result = app.run_on_main_thread(move || {
        if pid != std::process::id() as i32 {
            if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
                app.activateWithOptions(NSApplicationActivationOptions::empty());
            }
            return;
        }
        // The settings had it: the notch can no longer be the key window.
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if let Some(window) = NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .find(|w| w.isVisible() && w.canBecomeKeyWindow())
        {
            window.makeKeyAndOrderFront(None);
        }
    });
    if let Err(e) = result {
        log::warn!("cannot give the focus back: {e}");
    }
}

fn frontmost() -> Option<objc2::rc::Retained<NSRunningApplication>> {
    NSWorkspace::sharedWorkspace().frontmostApplication()
}

/// The active app, logged when it hides the notch.
pub fn foreground_class() -> String {
    frontmost()
        .and_then(|app| app.bundleIdentifier())
        .map(|id| id.to_string())
        .unwrap_or_default()
}

/// The active app has a window covering the notch's whole screen, menu bar
/// included. Needs no permission: only titles and pictures of windows do.
pub fn fullscreen_on_notch_screen(notch: &WebviewWindow) -> bool {
    let (Some(app), Ok(Some(monitor))) = (frontmost(), notch.current_monitor()) else {
        return false;
    };
    let pid = i64::from(app.processIdentifier());
    let scale = monitor.scale_factor();
    let position = monitor.position().to_logical::<f64>(scale);
    let size = monitor.size().to_logical::<f64>(scale);
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(windows) = CGWindowListCopyWindowInfo(options, 0) else {
        return false;
    };
    (0..windows.count()).any(|i| {
        let info = unsafe { windows.value_at_index(i) }.cast::<CFDictionary>();
        let Some(info) = (unsafe { info.as_ref() }) else {
            return false;
        };
        if unsafe { number(info, kCGWindowOwnerPID) } != Some(pid)
            || unsafe { number(info, kCGWindowLayer) } != Some(0)
        {
            return false;
        }
        unsafe { bounds(info) }.is_some_and(|r| {
            r.origin.x <= position.x
                && r.origin.y <= position.y
                && r.origin.x + r.size.width >= position.x + size.width
                && r.origin.y + r.size.height >= position.y + size.height
        })
    })
}

/// # Safety
/// `key`'s value, if any, must be a number.
unsafe fn number(info: &CFDictionary, key: &CFString) -> Option<i64> {
    let value = unsafe { info.value(std::ptr::from_ref(key).cast()) };
    unsafe { value.cast::<CFNumber>().as_ref() }.and_then(CFNumber::as_i64)
}

/// # Safety
/// `info` must describe a window, as listed by Core Graphics.
unsafe fn bounds(info: &CFDictionary) -> Option<CGRect> {
    let value = unsafe { info.value(std::ptr::from_ref(kCGWindowBounds).cast()) };
    let mut rect = CGRect::default();
    unsafe {
        CGRectMakeWithDictionaryRepresentation(value.cast::<CFDictionary>().as_ref(), &mut rect)
    }
    .then_some(rect)
}

/// The screen (`bounds`, physical pixels) has a camera notch: whatever is at
/// the middle of its top edge cannot be seen.
pub fn has_camera_notch(app: &AppHandle, bounds: Area, scale: f64) -> bool {
    let (send, receive) = mpsc::channel();
    let sent = app.run_on_main_thread(move || {
        let _ = send.send(MainThreadMarker::new().is_some_and(|mtm| {
            let logical = |v: i32| f64::from(v) / scale;
            NSScreen::screens(mtm).iter().any(|screen| {
                let frame = screen.frame();
                // macOS 12 and later.
                let known: bool =
                    unsafe { msg_send![&*screen, respondsToSelector: sel!(safeAreaInsets)] };
                known
                    && (frame.origin.x - logical(bounds.x)).abs() < 1.0
                    && (frame.size.width - logical(bounds.width)).abs() < 1.0
                    && (frame.size.height - logical(bounds.height)).abs() < 1.0
                    && screen.safeAreaInsets().top > 0.0
            })
        }));
    });
    sent.is_ok()
        && receive
            .recv_timeout(Duration::from_secs(1))
            .unwrap_or(false)
}

/// macOS' version and build, for crash reports (ADR-0014).
pub fn os_version() -> String {
    format!(
        "macOS {}",
        NSProcessInfo::processInfo().operatingSystemVersionString()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shapes_take_the_mouse() {
        let shapes = [[100.0, 0.0, 300.0, 36.0], [406.0, 0.0, 44.0, 36.0]];
        assert!(contains(&shapes, [100.0, 0.0]));
        assert!(contains(&shapes, [410.0, 35.0]));
        // The gap between them, below, and outside.
        assert!(!contains(&shapes, [403.0, 10.0]));
        assert!(!contains(&shapes, [200.0, 36.0]));
        assert!(!contains(&shapes, [99.0, 10.0]));
    }
}
