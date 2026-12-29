//! macOS and Linux: the default output's volume, on a thread of its own. The
//! system tells about every change (`Output::watch`), so nothing is polled.

use std::sync::mpsc::{self, Receiver, Sender};

use super::system::Output;
use super::{Command, Level};

/// Starts the audio thread; `on_change` gets each new level (`None` without
/// an output) and whether it came from outside the notch.
pub(super) fn spawn(on_change: impl Fn(Option<Level>, bool) + Send + 'static) -> Sender<Command> {
    let (commands, receiver) = mpsc::channel();
    let changes = commands.clone();
    std::thread::spawn(move || match Output::watch(changes) {
        Ok(output) => run(output, &receiver, on_change),
        Err(e) => {
            log::warn!("volume: {e}");
            on_change(None, false);
        }
    });
    commands
}

fn run(mut output: Output, receiver: &Receiver<Command>, on_change: impl Fn(Option<Level>, bool)) {
    let mut last = output.level();
    on_change(last, false);
    for command in receiver {
        // Set from the notch, the system's own notice of it finds no change.
        let external = match command {
            Command::Stop => break,
            Command::Set(percent) => {
                output.set(percent);
                // Moving the slider brings the sound back if it was muted.
                if percent > 0 && last.is_some_and(|l| l.muted) {
                    output.set_muted(false);
                }
                false
            }
            Command::ToggleMute => {
                output.set_muted(!last.is_some_and(|l| l.muted));
                false
            }
            Command::DeviceChanged | Command::Key(_) => true,
        };
        let now = output.level();
        if now != last {
            // An output that appears is no volume change.
            on_change(now, external && last.is_some());
            last = now;
        }
    }
}
