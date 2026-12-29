//! Linux: an X11 window, through XWayland in a Wayland session (Wayland lets
//! no app choose its place nor stay on top). It keeps its size; only the
//! visible shapes take the mouse.

use std::sync::{Mutex, OnceLock};

use gtk::cairo::{RectangleInt, Region};
use gtk::prelude::*;
use tauri::{AppHandle, Manager, WebviewWindow};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window as XWindow,
};
use x11rb::rust_connection::RustConnection;

use super::Shape;

static APP: OnceLock<AppHandle> = OnceLock::new();

/// Before GTK starts: X11 whatever the session, unless the user chose.
pub fn before_start() {
    let unset = |name: &str| std::env::var_os(name).is_none();
    let set = |name: &str, value: &str| {
        // Called first in `run`, before any other thread.
        unsafe { std::env::set_var(name, value) };
    };
    if unset("GDK_BACKEND") && !unset("DISPLAY") {
        set("GDK_BACKEND", "x11");
    }
    // WebKit's fast path shows an empty window with NVIDIA's own driver.
    if unset("WEBKIT_DISABLE_DMABUF_RENDERER")
        && std::path::Path::new("/proc/driver/nvidia/version").exists()
    {
        set("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
}

/// In a Wayland session the cursor's position is only known over X11
/// windows, ours included: it seems to stop where it left the notch.
pub fn cursor_known_everywhere() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_none()
}

/// Runs `f` with the GTK window, on the main thread as GTK requires.
fn with_window(
    window: &WebviewWindow,
    f: impl FnOnce(&gtk::ApplicationWindow) + Send + 'static,
) -> tauri::Result<()> {
    let target = window.clone();
    window.run_on_main_thread(move || match target.gtk_window() {
        Ok(window) => f(&window),
        Err(e) => log::warn!("no GTK window: {e}"),
    })
}

/// Once, at launch, before the window shows.
pub fn setup(notch: &WebviewWindow) -> tauri::Result<()> {
    let _ = APP.set(notch.app_handle().clone());
    with_window(notch, |window| {
        // Like a dock: above the others, on every workspace, never moved nor
        // resized by the window manager.
        window.set_type_hint(gtk::gdk::WindowTypeHint::Dock);
        window.set_skip_taskbar_hint(true);
        window.set_skip_pager_hint(true);
        window.set_accept_focus(false);
        window.stick();
        window.set_keep_above(true);
    })
}

/// Called again every second: only touches what changed.
pub fn prepare_overlay(window: &WebviewWindow) -> tauri::Result<()> {
    with_window(window, |window| {
        let typing = crate::notch::typing();
        if window.accepts_focus() != typing {
            window.set_accept_focus(typing);
        }
    })
}

/// GTK ignores a plain resize of a window the user cannot resize.
pub fn set_size(window: &WebviewWindow, width: f64, height: f64) -> tauri::Result<()> {
    with_window(window, move |window| {
        window.set_size_request(width.round() as i32, height.round() as i32);
    })
}

pub fn restrict_to_shapes(
    window: &WebviewWindow,
    _edge: crate::placement::Edge,
    shapes: &[Shape],
) -> tauri::Result<()> {
    let scale = window.scale_factor()?;
    let rects: Vec<RectangleInt> = shapes.iter().map(|s| logical(s, scale)).collect();
    with_window(window, move |window| {
        let region = Region::create_rectangles(&rects);
        window.input_shape_combine_region(Some(&region));
        // Without a compositor the rest of the window would be black.
        let composited = WidgetExt::screen(window).is_some_and(|s| s.is_composited());
        window.shape_combine_region((!composited).then_some(&region));
    })
}

/// A shape in GTK's pixels, rounded outwards.
fn logical(shape: &Shape, scale: f64) -> RectangleInt {
    let down = |v: i32| (f64::from(v) / scale).floor() as i32;
    let up = |v: i32| (f64::from(v) / scale).ceil() as i32;
    let (x, y) = (down(shape.x), down(shape.y));
    RectangleInt::new(
        x,
        y,
        up(shape.x + shape.width) - x,
        up(shape.y + shape.height) - y,
    )
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
    }
}

/// Our own link to the X server, to ask about other apps' windows.
struct Server {
    connection: RustConnection,
    root: XWindow,
    atoms: Atoms,
}

type XResult<T> = Result<T, Box<dyn std::error::Error>>;

impl Server {
    fn connect() -> XResult<Self> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let atoms = Atoms::new(&connection)?.reply()?;
        Ok(Self {
            connection,
            root,
            atoms,
        })
    }

    fn active_window(&self) -> XResult<Option<XWindow>> {
        let reply = self
            .connection
            .get_property(
                false,
                self.root,
                self.atoms._NET_ACTIVE_WINDOW,
                AtomEnum::WINDOW,
                0,
                1,
            )?
            .reply()?;
        Ok(reply
            .value32()
            .and_then(|mut values| values.next())
            .filter(|w| *w != 0))
    }

    /// The active window if it is fullscreen: its center, on the whole desk.
    fn fullscreen_center(&self) -> XResult<Option<(i32, i32)>> {
        let Some(window) = self.active_window()? else {
            return Ok(None);
        };
        let state = self
            .connection
            .get_property(
                false,
                window,
                self.atoms._NET_WM_STATE,
                AtomEnum::ATOM,
                0,
                32,
            )?
            .reply()?;
        let fullscreen = state
            .value32()
            .is_some_and(|mut s| s.any(|a| a == self.atoms._NET_WM_STATE_FULLSCREEN));
        if !fullscreen {
            return Ok(None);
        }
        let size = self.connection.get_geometry(window)?.reply()?;
        let at = self
            .connection
            .translate_coordinates(window, self.root, 0, 0)?
            .reply()?;
        Ok(Some((
            i32::from(at.dst_x) + i32::from(size.width) / 2,
            i32::from(at.dst_y) + i32::from(size.height) / 2,
        )))
    }

    fn class(&self, window: XWindow) -> XResult<String> {
        let reply = self
            .connection
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)?
            .reply()?;
        let text = String::from_utf8_lossy(&reply.value).into_owned();
        Ok(text.trim_end_matches('\0').replace('\0', "."))
    }

    fn activate(&self, window: XWindow) -> XResult<()> {
        // 2: on the user's behalf, like a taskbar.
        let message =
            ClientMessageEvent::new(32, window, self.atoms._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
        self.connection.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
            message,
        )?;
        self.connection.flush()?;
        Ok(())
    }
}

static SERVER: Mutex<Option<Server>> = Mutex::new(None);

/// Asks the X server, connecting first if needed. A failure (a window closed
/// meanwhile, mostly) is no answer; the link is made again next time.
fn ask<T>(question: impl FnOnce(&Server) -> XResult<Option<T>>) -> Option<T> {
    let mut server = SERVER.lock().unwrap();
    if server.is_none() {
        *server = Server::connect().ok();
    }
    match question(server.as_ref()?) {
        Ok(answer) => answer,
        Err(_) => {
            *server = None;
            None
        }
    }
}

/// In a Wayland session, only sees the apps that run through XWayland.
pub fn fullscreen_on_notch_screen(notch: &WebviewWindow) -> bool {
    let Some((x, y)) = ask(Server::fullscreen_center) else {
        return false;
    };
    let Ok(Some(monitor)) = notch.current_monitor() else {
        return false;
    };
    let (at, size) = (monitor.position(), monitor.size());
    x >= at.x && x < at.x + size.width as i32 && y >= at.y && y < at.y + size.height as i32
}

pub fn foreground_class() -> String {
    ask(|s| match s.active_window()? {
        Some(window) => s.class(window).map(Some),
        None => Ok(None),
    })
    .unwrap_or_default()
}

/// Whoever had the keyboard before `bring_to_front`.
static PREVIOUS: Mutex<Option<XWindow>> = Mutex::new(None);

pub fn bring_to_front(window: &WebviewWindow) -> tauri::Result<()> {
    *PREVIOUS.lock().unwrap() = ask(Server::active_window);
    with_window(window, |window| window.present())
}

pub fn give_back_foreground() {
    let previous = PREVIOUS.lock().unwrap().take();
    if let Some(window) = previous {
        ask(|s| s.activate(window).map(Some));
    }
}

/// The distribution's name and version, for crash reports (ADR-0014).
pub fn os_version() -> String {
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = release
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map_or("Linux", |name| name.trim_matches('"'));
    format!("{name} ({desktop} {session})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_are_rounded_outwards() {
        let shape = Shape {
            x: 3,
            y: 0,
            width: 10,
            height: 7,
            radius: 0,
            detached: false,
            flare: 0,
        };
        let rect = logical(&shape, 2.0);
        assert_eq!((rect.x(), rect.y()), (1, 0));
        assert_eq!((rect.width(), rect.height()), (6, 4));
    }
}
