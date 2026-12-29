//! OS-specific tweaks for the notch window. Each OS gets its own module.

/// A visible card of the notch, in physical pixels relative to the window.
/// The first card of a notch is attached to its edge (square corners on that
/// side); a pill and the other cards of the separate layout are `detached`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub radius: i32,
    pub detached: bool,
    /// Radius of the outward curves on both sides where an attached shape
    /// meets the screen edge (DF-0028); 0 for none.
    pub flare: i32,
}

/// A volume or media key that a module can take over from Windows, which
/// then shows nothing (ADR-0020).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Key {
    VolumeUp,
    VolumeDown,
    VolumeMute,
    PlayPause,
    Next,
    Previous,
}

/// The keys a module takes over, all at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyGroup {
    /// Volume up, down, mute: the Volume module.
    Volume,
    /// Play / pause, next, previous: the Media module.
    Media,
}

impl Key {
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn group(self) -> KeyGroup {
        match self {
            Key::VolumeUp | Key::VolumeDown | Key::VolumeMute => KeyGroup::Volume,
            _ => KeyGroup::Media,
        }
    }
}

/// What a module does with a key it took over. Called on the key hook's
/// thread: it must return at once (send a command to its own thread).
pub type KeyHandler = std::sync::Arc<dyn Fn(Key) + Send + Sync>;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{
    bring_to_front, capture_keys, foreground_class, fullscreen_on_notch_screen,
    give_back_foreground, hide_frame, os_version, prepare_overlay, restrict_to_shapes,
    set_cursor_resistance, set_resistance_rect, set_resistance_strength, take_breakthrough,
    track_foreground,
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{
    before_start, bring_to_front, cursor_known_everywhere, foreground_class,
    fullscreen_on_notch_screen, give_back_foreground, os_version, prepare_overlay,
    restrict_to_shapes, set_size, setup,
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{
    bring_to_front, foreground_class, fullscreen_on_notch_screen, give_back_foreground,
    has_camera_notch, os_version, prepare_overlay, restrict_to_shapes, setup,
};

#[cfg(not(windows))]
pub fn track_foreground(_notch: &tauri::WebviewWindow) -> tauri::Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub fn hide_frame(_window: &tauri::WebviewWindow) -> tauri::Result<()> {
    Ok(())
}

/// The cursor is known wherever it is (`watch_leave`).
#[cfg(not(target_os = "linux"))]
pub fn cursor_known_everywhere() -> bool {
    true
}

/// Taking keys over needs a system-wide keyboard hook: Windows only for now.
#[cfg(not(windows))]
pub fn capture_keys(_group: KeyGroup, _handler: Option<KeyHandler>) {}

/// Cursor resistance needs a system-wide mouse hook: Windows only for now.
#[cfg(not(windows))]
pub fn set_cursor_resistance(_active: bool) {}

#[cfg(not(windows))]
pub fn set_resistance_rect(_rect: crate::resistance::Rect) {}

#[cfg(not(windows))]
pub fn set_resistance_strength(_strength: crate::resistance::Strength) {}

#[cfg(not(windows))]
pub fn take_breakthrough() -> Option<crate::resistance::Breakthrough> {
    None
}
