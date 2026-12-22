use std::{cell::RefCell, rc::Rc, time::Duration};

use rfd::{FileDialog, MessageDialog, MessageLevel};
use toa_core::{
    domain::{PlaybackState, PlaybackStatus},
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

fn show_error(error: &str) {
    MessageDialog::new()
        .set_level(MessageLevel::Error)
        .set_title("Toa")
        .set_description(error)
        .show();
}

pub fn run(mut playback: impl PlaybackControls + 'static) -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    refresh(&ui, playback.poll());
    let playback = Rc::new(RefCell::new(playback));

    let window = ui.as_weak();
    let controls = playback.clone();
    ui.on_open_file(move || {
        let Some(path) = FileDialog::new()
            .add_filter("Audio", &["mp3", "flac", "wav", "m4a", "ogg"])
            .pick_file()
        else {
            return;
        };
        let ui = window.unwrap();
        let result = controls.borrow_mut().open(path);
        if let Err(error) = result {
            show_error(&error);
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
            show_error(&error);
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
