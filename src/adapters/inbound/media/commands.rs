use std::time::Duration;

use souvlaki::{MediaControlEvent as Key, SeekDirection};
use toa_core::ports::inbound::Command;

use super::SystemCommand;

pub(super) fn translate(event: Key) -> Option<SystemCommand> {
    let command = match event {
        Key::Play => Command::Play,
        Key::Pause => Command::Pause,
        Key::Toggle => Command::Toggle,
        Key::Stop => Command::Stop,
        Key::Previous => Command::Previous,
        Key::Next => Command::Next,
        Key::SetVolume(volume) if volume.is_finite() => Command::SetVolume(volume as f32),
        Key::SetShuffle(enabled) => Command::SetShuffle(enabled),
        Key::SetPosition(position) => Command::Seek(position.0),
        Key::Seek(direction) => seek(direction, Duration::from_secs(10)),
        Key::SeekBy(direction, amount) => seek(direction, amount),
        Key::Raise => return Some(SystemCommand::Raise),
        Key::Quit => return Some(SystemCommand::Quit),
        Key::OpenUri(uri) => {
            let path = url::Url::parse(&uri).ok()?.to_file_path().ok()?;
            return path.is_file().then_some(SystemCommand::OpenFile(path));
        }
        _ => return None,
    };
    Some(SystemCommand::Playback(command))
}

fn seek(direction: SeekDirection, amount: Duration) -> Command {
    match direction {
        SeekDirection::Forward => Command::Forward(amount),
        SeekDirection::Backward => Command::Backward(amount),
    }
}
