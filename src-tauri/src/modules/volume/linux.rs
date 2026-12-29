//! PulseAudio, or PipeWire which speaks its language, through `pactl`.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command as Process, Stdio};
use std::sync::mpsc::Sender;

use super::{Command, Level};

const SINK: &str = "@DEFAULT_SINK@";

pub(super) struct Output {
    /// `pactl subscribe`, which prints a line per change.
    events: Child,
}

fn pactl(arguments: &[&str]) -> std::io::Result<Process> {
    let mut process = Process::new("pactl");
    // Its words are read here: never translated.
    process.env("LC_ALL", "C").args(arguments);
    process.stdin(Stdio::null()).stderr(Stdio::null());
    Ok(process)
}

impl Output {
    pub fn watch(changes: Sender<Command>) -> std::io::Result<Self> {
        let mut events = pactl(&["subscribe"])?.stdout(Stdio::piped()).spawn()?;
        if let Some(lines) = events.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(lines).lines().map_while(Result::ok) {
                    if about_output(&line) && changes.send(Command::DeviceChanged).is_err() {
                        break;
                    }
                }
            });
        }
        Ok(Self { events })
    }

    pub fn level(&mut self) -> Option<Level> {
        let ask = |what: &str| {
            let output = pactl(&[what, SINK]).ok()?.output().ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        Some(Level {
            percent: percent(&ask("get-sink-volume")?)?,
            muted: ask("get-sink-mute")?.contains("yes"),
        })
    }

    pub fn set(&self, percent: u8) {
        self.run(&["set-sink-volume", SINK, &format!("{percent}%")]);
    }

    pub fn set_muted(&self, muted: bool) {
        self.run(&["set-sink-mute", SINK, if muted { "1" } else { "0" }]);
    }

    fn run(&self, arguments: &[&str]) {
        let result = pactl(arguments).and_then(|mut p| p.stdout(Stdio::null()).status());
        if let Err(e) = result {
            log::warn!("volume: {e}");
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.events.kill();
        let _ = self.events.wait();
    }
}

/// "Event 'change' on sink #56", or on the server (another default output);
/// not "sink-input", an app's own volume.
fn about_output(line: &str) -> bool {
    line.contains(" on sink #") || line.contains(" on server")
}

/// First channel of "Volume: front-left: 32768 /  50% / -18.06 dB, …". Louder
/// than 100 % exists there, not in the notch.
fn percent(text: &str) -> Option<u8> {
    let value = text.split('%').next()?.rsplit([' ', '/']).next()?;
    Some(value.parse::<u32>().ok()?.min(100) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_first_channel() {
        let text = "Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 0 /   0% / -inf dB\n        balance 0.00";
        assert_eq!(percent(text), Some(50));
        assert_eq!(percent("Volume: mono: 98304 / 150% / 10.57 dB"), Some(100));
        assert_eq!(percent(""), None);
    }

    #[test]
    fn follows_the_outputs_only() {
        assert!(about_output("Event 'change' on sink #56"));
        assert!(about_output("Event 'change' on server"));
        assert!(!about_output("Event 'new' on sink-input #12"));
        assert!(!about_output("Event 'change' on source #3"));
    }
}
