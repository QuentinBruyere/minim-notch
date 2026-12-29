//! Linux: MPRIS, which players and browsers speak on the session bus. They
//! tell about every change, so nothing is polled.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use base64::Engine;
use zbus::blocking::{Connection, MessageIterator, Proxy, fdo};
use zbus::zvariant::{OwnedValue, Value};

use super::{Command, Timeline, Track};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// Covers past this size are not read.
const MAX_COVER_BYTES: u64 = 8 * 1024 * 1024;
/// Largest side of the cover sent to the notch, as on Windows.
const COVER_PX: u32 = 160;

pub(super) fn spawn(on_change: impl Fn(Option<Track>) + Send + 'static) -> Sender<Command> {
    let (commands, receiver) = mpsc::channel();
    let refresh = commands.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(&receiver, &refresh, &on_change) {
            log::warn!("media: {e}");
            on_change(None);
        }
    });
    commands
}

/// Asks to read again at each message matching `rule`, until the connection
/// closes.
fn refresh_on(bus: &Connection, rule: &str, refresh: &Sender<Command>) -> zbus::Result<()> {
    let messages = MessageIterator::for_match_rule(rule, bus, None)?;
    let refresh = refresh.clone();
    std::thread::spawn(move || {
        for message in messages {
            if message.is_err() || refresh.send(Command::Refresh).is_err() {
                break;
            }
        }
    });
    Ok(())
}

fn run(
    receiver: &Receiver<Command>,
    refresh: &Sender<Command>,
    on_change: &impl Fn(Option<Track>),
) -> zbus::Result<()> {
    let bus = Connection::session()?;
    // Properties changed, or the user moved in the track.
    refresh_on(&bus, &format!("type='signal',path='{PATH}'"), refresh)?;
    // Players that start or quit.
    refresh_on(
        &bus,
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
        refresh,
    )?;
    let mut shown: Option<String> = None;
    let mut cover = Cover::default();
    let _ = refresh.send(Command::Refresh);
    for command in receiver {
        let result = match command {
            Command::Refresh => {
                let mut players = players(&bus);
                let index = choose(&players, shown.as_deref());
                let player = index.map(|i| players.swap_remove(i));
                shown = player.as_ref().map(|p| p.name.clone());
                on_change(player.map(|p| Track {
                    cover: p.art.and_then(|url| cover.get(&url)),
                    ..p.track
                }));
                Ok(())
            }
            Command::Previous => control(&bus, shown.as_deref(), "Previous"),
            Command::TogglePlayPause => control(&bus, shown.as_deref(), "PlayPause"),
            Command::Next => control(&bus, shown.as_deref(), "Next"),
            Command::Seek(to) => seek(&bus, shown.as_deref(), to),
            Command::Stop => break,
        };
        if let Err(e) = result {
            log::warn!("media control: {e}");
        }
    }
    // Ends the two listening threads.
    let _ = bus.close();
    Ok(())
}

struct Player {
    name: String,
    track: Track,
    art: Option<String>,
}

fn proxy<'a>(bus: &Connection, player: &'a str) -> zbus::Result<Proxy<'a>> {
    Proxy::new(bus, player, PATH, PLAYER)
}

fn control(bus: &Connection, player: Option<&str>, method: &str) -> zbus::Result<()> {
    if let Some(player) = player {
        proxy(bus, player)?.call_method(method, &())?;
    }
    Ok(())
}

/// By the distance from where the track is: an absolute place would need the
/// track's own path.
fn seek(bus: &Connection, player: Option<&str>, to: Duration) -> zbus::Result<()> {
    if let Some(player) = player {
        let proxy = proxy(bus, player)?;
        let now: i64 = proxy.get_property("Position")?;
        proxy.call_method("Seek", &(to.as_micros() as i64 - now))?;
    }
    Ok(())
}

fn players(bus: &Connection) -> Vec<Player> {
    let names = fdo::DBusProxy::new(bus).and_then(|dbus| Ok(dbus.list_names()?));
    names
        .unwrap_or_default()
        .iter()
        .filter(|name| name.starts_with(PREFIX))
        .filter_map(|name| read(bus, name.as_str()))
        .collect()
}

fn read(bus: &Connection, name: &str) -> Option<Player> {
    let properties: HashMap<String, OwnedValue> =
        Proxy::new(bus, name, PATH, "org.freedesktop.DBus.Properties")
            .ok()?
            .call("GetAll", &(PLAYER))
            .ok()?;
    player(name, &properties)
}

fn player(name: &str, properties: &HashMap<String, OwnedValue>) -> Option<Player> {
    let yes = |key: &str| matches!(properties.get(key).map(|v| &**v), Some(Value::Bool(true)));
    let status = properties.get("PlaybackStatus").and_then(|v| text(v))?;
    if !matches!(status.as_str(), "Playing" | "Paused") {
        return None;
    }
    let Value::Dict(metadata) = &**properties.get("Metadata")? else {
        return None;
    };
    let metadata: HashMap<String, Value> = metadata
        .iter()
        .filter_map(|(key, value)| Some((text(key)?, plain(value).try_clone().ok()?)))
        .collect();
    let title = metadata.get("xesam:title").and_then(text)?;
    if title.is_empty() {
        return None;
    }
    let artist = match metadata.get("xesam:artist") {
        Some(Value::Array(names)) => names.iter().filter_map(text).collect::<Vec<_>>().join(", "),
        Some(value) => text(value).unwrap_or_default(),
        None => String::new(),
    };
    // Microseconds; some players leave the length out, or at 0.
    let duration = metadata.get("mpris:length").and_then(micros);
    let timeline = duration.filter(|d| !d.is_zero()).map(|duration| Timeline {
        position: properties
            .get("Position")
            .and_then(|v| micros(v))
            .unwrap_or_default()
            .min(duration),
        duration,
        at: Instant::now(),
        can_seek: yes("CanSeek"),
    });
    Some(Player {
        name: name.to_owned(),
        art: metadata.get("mpris:artUrl").and_then(text),
        track: Track {
            title,
            artist,
            cover: None,
            playing: status == "Playing",
            can_previous: yes("CanGoPrevious"),
            can_next: yes("CanGoNext"),
            can_toggle: yes("CanPlay") || yes("CanPause"),
            expects_timeline: timeline.is_some(),
            timeline,
        },
    })
}

/// Without the variant some values come wrapped in.
fn plain<'a, 'v>(value: &'a Value<'v>) -> &'a Value<'v> {
    match value {
        Value::Value(inner) => plain(inner),
        other => other,
    }
}

fn text(value: &Value) -> Option<String> {
    match plain(value) {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn micros(value: &Value) -> Option<Duration> {
    let micros = match plain(value) {
        Value::I64(n) => u64::try_from(*n).ok()?,
        Value::U64(n) => *n,
        Value::I32(n) => u64::try_from(*n).ok()?,
        Value::U32(n) => u64::from(*n),
        Value::F64(n) => *n as u64,
        _ => return None,
    };
    Some(Duration::from_micros(micros))
}

/// One playing, the one already shown first; else the one already shown.
fn choose(players: &[Player], shown: Option<&str>) -> Option<usize> {
    let rank = |p: &Player| (p.track.playing, Some(p.name.as_str()) == shown);
    (0..players.len()).max_by_key(|i| (rank(&players[*i]), std::cmp::Reverse(*i)))
}

/// The last cover read, by its address.
#[derive(Default)]
struct Cover {
    url: String,
    data: Option<String>,
}

impl Cover {
    /// Files only: the notch fetches nothing from the web (Spotify's covers).
    fn get(&mut self, url: &str) -> Option<String> {
        if self.url != url {
            self.url = url.to_owned();
            self.data = file_path(url).and_then(|path| {
                shrink(&path)
                    .inspect_err(|e| log::info!("media: no cover: {e}"))
                    .ok()
            });
        }
        self.data.clone()
    }
}

/// The path of a `file://` address, `%20` and the like decoded.
fn file_path(url: &str) -> Option<String> {
    let path = url.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let [first, after @ ..] = rest {
        rest = after;
        let decoded = (*first == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match decoded {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => bytes.push(*first),
        }
    }
    String::from_utf8(bytes).ok()
}

fn shrink(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    if std::fs::metadata(path)?.len() > MAX_COVER_BYTES {
        return Err("too big".into());
    }
    let picture = image::load_from_memory(&std::fs::read(path)?)?;
    let small = picture.thumbnail(COVER_PX, COVER_PX).to_rgba8();
    let mut png = std::io::Cursor::new(Vec::new());
    small.write_to(&mut png, image::ImageFormat::Png)?;
    let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    Ok(format!("data:image/png;base64,{data}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(status: &str, title: &str) -> HashMap<String, OwnedValue> {
        let owned = |v: Value<'_>| OwnedValue::try_from(v).unwrap();
        let metadata: HashMap<String, Value> = HashMap::from([
            ("xesam:title".into(), Value::from(title.to_owned())),
            ("xesam:artist".into(), Value::from(vec!["A", "B"])),
            ("mpris:length".into(), Value::from(200_000_000i64)),
        ]);
        HashMap::from([
            (
                "PlaybackStatus".into(),
                owned(Value::from(status.to_owned())),
            ),
            ("Metadata".into(), owned(Value::from(metadata))),
            ("Position".into(), owned(Value::from(5_000_000i64))),
            ("CanGoNext".into(), owned(Value::from(true))),
        ])
    }

    #[test]
    fn reads_a_player() {
        let player = player("p", &properties("Playing", "Song")).unwrap();
        assert_eq!(player.track.title, "Song");
        assert_eq!(player.track.artist, "A, B");
        assert!(player.track.can_next && !player.track.can_previous);
        let timeline = player.track.timeline.unwrap();
        assert_eq!(timeline.position, Duration::from_secs(5));
        assert_eq!(timeline.duration, Duration::from_secs(200));
        assert!(super::player("p", &properties("Stopped", "Song")).is_none());
        assert!(super::player("p", &properties("Playing", "")).is_none());
    }

    #[test]
    fn the_playing_one_wins_then_the_one_shown() {
        let get = |name: &str, status: &str| player(name, &properties(status, "Song")).unwrap();
        let players = [get("a", "Paused"), get("b", "Playing"), get("c", "Paused")];
        assert_eq!(choose(&players, Some("c")), Some(1));
        let players = [get("a", "Paused"), get("c", "Paused")];
        assert_eq!(choose(&players, Some("c")), Some(1));
        assert_eq!(choose(&players, None), Some(0));
        assert_eq!(choose(&[], None), None);
    }

    #[test]
    fn covers_are_files_only() {
        assert_eq!(file_path("file:///tmp/a%20b.png").unwrap(), "/tmp/a b.png");
        assert_eq!(file_path("file:///tmp/100%.png").unwrap(), "/tmp/100%.png");
        assert_eq!(file_path("https://i.scdn.co/image/x"), None);
    }
}
