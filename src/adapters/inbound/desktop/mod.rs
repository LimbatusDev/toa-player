mod language;

use std::{cell::RefCell, rc::Rc, time::Duration};

use rfd::{FileDialog, MessageDialog, MessageLevel};
use toa_core::{
    domain::{PlaybackError, PlaybackState, PlaybackStatus},
    ports::inbound::PlaybackControls,
};

slint::include_modules!();

fn format_time(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn refresh(ui: &AppWindow, status: PlaybackStatus<'_>) {
    ui.set_track(status.track.map_or("", |track| track.title.as_str()).into());
    ui.set_playing(status.state == PlaybackState::Playing);
    ui.set_can_stop(status.state != PlaybackState::Stopped);
    ui.set_volume(status.volume);
    let mut elapsed = format_time(status.position);
    if let Some(duration) = status.duration {
        elapsed.push_str(&format!(" / {}", format_time(duration)));
    }
    ui.set_elapsed(elapsed.into());
}

fn show_error(ui: &AppWindow, error: PlaybackError) {
    let message = match error {
        PlaybackError::OpenFile(reason) => ui.invoke_file_open_error(reason.into()),
        PlaybackError::DecodeAudio(reason) => ui.invoke_decode_error(reason.into()),
        PlaybackError::OpenOutput(reason) => ui.invoke_output_error(reason.into()),
    };
    MessageDialog::new()
        .set_level(MessageLevel::Error)
        .set_title("Toa")
        .set_description(message.as_str())
        .show();
}

pub fn run(mut playback: impl PlaybackControls + 'static) -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    language::setup(&ui, dirs::config_dir().map(|dir| dir.join("toa")));
    refresh(&ui, playback.poll());
    let playback = Rc::new(RefCell::new(playback));

    let window = ui.as_weak();
    let controls = playback.clone();
    ui.on_open_file(move || {
        let ui = window.unwrap();
        let Some(path) = FileDialog::new()
            .set_title(ui.get_file_dialog_title().as_str())
            .add_filter(
                ui.get_audio_filter().as_str(),
                &["mp3", "flac", "wav", "m4a", "ogg"],
            )
            .pick_file()
        else {
            return;
        };
        let result = controls.borrow_mut().open(path);
        if let Err(error) = result {
            show_error(&ui, error);
            return;
        }
        refresh(&ui, controls.borrow_mut().poll());
    });

    let window = ui.as_weak();
    let controls = playback.clone();
    ui.on_toggle_playback(move || {
        let ui = window.unwrap();
        let result = controls.borrow_mut().toggle();
        if let Err(error) = result {
            show_error(&ui, error);
        }
        refresh(&ui, controls.borrow_mut().poll());
    });

    let window = ui.as_weak();
    let controls = playback.clone();
    ui.on_stop(move || {
        let mut controls = controls.borrow_mut();
        controls.stop();
        refresh(&window.unwrap(), controls.poll());
    });

    let controls = playback.clone();
    ui.on_volume_changed(move |volume| controls.borrow_mut().set_volume(volume));

    let window = ui.as_weak();
    ui.on_refresh(move || refresh(&window.unwrap(), playback.borrow_mut().poll()));

    ui.run()
}
