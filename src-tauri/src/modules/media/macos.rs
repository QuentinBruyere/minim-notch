//! macOS: Spotify and Apple Music, which announce every change themselves.
//! Apple closed the system's own "now playing" to other apps (macOS 15.4), so
//! the rest (browsers…) cannot be seen.
//!
//! Listening needs no permission. The buttons send Apple events: macOS asks
//! the user once per app, at the first click.

use std::ffi::c_void;
use std::process::{Command as Process, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{
    CFDictionary, CFNotificationCenter, CFNotificationName, CFNotificationSuspensionBehavior,
    CFString,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use super::{Command, Timeline, Track};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum App {
    Spotify,
    Music,
}

impl App {
    fn bundle_id(self) -> &'static str {
        match self {
            App::Spotify => "com.spotify.client",
            App::Music => "com.apple.Music",
        }
    }

    fn notification(self) -> &'static str {
        match self {
            App::Spotify => "com.spotify.client.PlaybackStateChanged",
            App::Music => "com.apple.Music.playerInfo",
        }
    }
}

/// What each app last said, the latest last; an app that stopped is out.
static PLAYERS: Mutex<Vec<(App, Track)>> = Mutex::new(Vec::new());
/// Told to read `PLAYERS` again, while the module runs.
static CHANGES: Mutex<Option<Sender<Command>>> = Mutex::new(None);

pub(super) fn spawn(on_change: impl Fn(Option<Track>) + Send + 'static) -> Sender<Command> {
    let (commands, receiver) = mpsc::channel();
    *CHANGES.lock().unwrap() = Some(commands.clone());
    // For the app's whole life: said while the module is off is still true.
    static LISTEN: Once = Once::new();
    LISTEN.call_once(listen);
    let _ = commands.send(Command::Refresh);
    std::thread::spawn(move || {
        let mut shown = None;
        for command in receiver {
            match command {
                Command::Refresh => {
                    let player = choose(&PLAYERS.lock().unwrap());
                    shown = player.as_ref().map(|(app, _)| *app);
                    on_change(player.map(|(_, track)| track));
                }
                Command::Previous => tell(shown, "previous track"),
                Command::TogglePlayPause => tell(shown, "playpause"),
                Command::Next => tell(shown, "next track"),
                Command::Seek(to) => {
                    tell(shown, &format!("set player position to {}", to.as_secs()));
                }
                Command::Stop => break,
            }
        }
    });
    commands
}

/// The one playing, else the last one that said something.
fn choose(players: &[(App, Track)]) -> Option<(App, Track)> {
    players
        .iter()
        .rfind(|(_, track)| track.playing)
        .or(players.last())
        .cloned()
}

/// One of the app's own commands; never starts an app that was quit.
fn tell(app: Option<App>, what: &str) {
    let Some(app) = app else { return };
    let id = app.bundle_id();
    let script = format!(
        "if application id \"{id}\" is running then tell application id \"{id}\" to {what}"
    );
    std::thread::spawn(move || {
        let result = Process::new("/usr/bin/osascript")
            .args(["-e", &script])
            .stdin(Stdio::null())
            .output();
        match result {
            Ok(output) if !output.status.success() => log::warn!(
                "media control: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
            Err(e) => log::warn!("media control: {e}"),
            _ => {}
        }
    });
}

fn listen() {
    let Some(center) = CFNotificationCenter::distributed_center() else {
        log::warn!("media: no notification center");
        return;
    };
    for app in [App::Spotify, App::Music] {
        let name = CFString::from_static_str(app.notification());
        // At once: AppKit holds them back while the app is not active, which
        // the notch never is.
        unsafe {
            center.add_observer(
                std::ptr::null(),
                Some(announced),
                Some(&name),
                std::ptr::null(),
                CFNotificationSuspensionBehavior::DeliverImmediately,
            );
        }
    }
}

unsafe extern "C-unwind" fn announced(
    _: *mut CFNotificationCenter,
    _: *mut c_void,
    name: *const CFNotificationName,
    _: *const c_void,
    info: *const CFDictionary,
) {
    // Both valid for the length of the call; a CFDictionary is an
    // NSDictionary.
    let (Some(name), Some(info)) = (unsafe { name.as_ref() }, unsafe {
        info.cast::<NSDictionary<NSString, AnyObject>>().as_ref()
    }) else {
        return;
    };
    let name = name.to_string();
    let Some(app) = [App::Spotify, App::Music]
        .into_iter()
        .find(|app| app.notification() == name)
    else {
        return;
    };
    let value = |key: &str| info.objectForKey(&NSString::from_str(key));
    let text = |key: &str| {
        value(key)
            .and_then(|v: Retained<AnyObject>| v.downcast::<NSString>().ok())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    let number = |key: &str| {
        value(key)
            .and_then(|v: Retained<AnyObject>| v.downcast::<NSNumber>().ok())
            .map(|n| n.doubleValue())
    };
    let track = track(
        &text("Player State"),
        text("Name"),
        text("Artist"),
        // Spotify only: Music does not say where it is.
        number("Playback Position").zip(number("Duration")),
    );
    {
        let mut players = PLAYERS.lock().unwrap();
        players.retain(|(a, _)| *a != app);
        if let Some(track) = track {
            players.push((app, track));
        }
    }
    if let Some(changes) = CHANGES.lock().unwrap().as_ref() {
        let _ = changes.send(Command::Refresh);
    }
}

/// `timeline`: position in seconds, duration in milliseconds.
fn track(
    state: &str,
    title: String,
    artist: String,
    timeline: Option<(f64, f64)>,
) -> Option<Track> {
    if title.is_empty() || !matches!(state, "Playing" | "Paused") {
        return None;
    }
    let timeline = timeline
        .filter(|(_, duration)| *duration > 0.0)
        .map(|(position, duration)| {
            let duration = Duration::from_millis(duration as u64);
            Timeline {
                position: Duration::from_secs_f64(position.max(0.0)).min(duration),
                duration,
                at: Instant::now(),
                can_seek: true,
            }
        });
    Some(Track {
        title,
        artist,
        // On the web (Spotify) or behind a permission (Music): the notch
        // fetches nothing, the module's icon shows instead.
        cover: None,
        playing: state == "Playing",
        can_previous: true,
        can_next: true,
        can_toggle: true,
        expects_timeline: timeline.is_some(),
        timeline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing(title: &str, state: &str) -> Track {
        track(state, title.into(), "Artist".into(), None).unwrap()
    }

    #[test]
    fn reads_an_announcement() {
        let track = track(
            "Playing",
            "Song".into(),
            "A".into(),
            Some((12.5, 200_000.0)),
        )
        .unwrap();
        let timeline = track.timeline.unwrap();
        assert!(track.playing);
        assert_eq!(timeline.position, Duration::from_millis(12_500));
        assert_eq!(timeline.duration, Duration::from_secs(200));
        assert!(super::track("Stopped", "Song".into(), String::new(), None).is_none());
    }

    #[test]
    fn the_playing_app_wins() {
        let players = [
            (App::Music, playing("a", "Playing")),
            (App::Spotify, playing("b", "Paused")),
        ];
        assert_eq!(choose(&players).unwrap().0, App::Music);
        let players = [
            (App::Music, playing("a", "Paused")),
            (App::Spotify, playing("b", "Paused")),
        ];
        assert_eq!(choose(&players).unwrap().0, App::Spotify);
    }
}
