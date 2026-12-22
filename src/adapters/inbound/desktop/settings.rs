use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use slint::{ComponentHandle, Model, SharedString, VecModel};

use super::{AppWindow, Settings};
use crate::adapters::outbound::audio;

#[derive(Clone, Debug)]
pub struct PlaybackSettings {
    pub crossfade: i32,
    pub normalize_volume: bool,
    pub resume_on_start: bool,
    pub audio_output: Option<String>,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            crossfade: 0,
            normalize_volume: false,
            resume_on_start: true,
            audio_output: None,
        }
    }
}

pub fn load(config_dir: Option<&Path>) -> PlaybackSettings {
    let mut settings = PlaybackSettings::default();
    let Some(text) = config_dir.and_then(|dir| fs::read_to_string(dir.join("playback")).ok())
    else {
        return settings;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "crossfade" => {
                if let Ok(seconds) = value.trim().parse::<i32>() {
                    settings.crossfade = seconds.clamp(0, 12);
                }
            }
            "normalize_volume" => settings.normalize_volume = value.trim() == "true",
            "resume_on_start" => settings.resume_on_start = value.trim() != "false",
            "audio_output" => {
                let name = value.trim();
                settings.audio_output = (!name.is_empty()).then(|| name.to_owned());
            }
            _ => {}
        }
    }
    settings
}

fn save(config_dir: &Path, settings: &PlaybackSettings) {
    let content = format!(
        "crossfade={}\nnormalize_volume={}\nresume_on_start={}\naudio_output={}\n",
        settings.crossfade.clamp(0, 12),
        settings.normalize_volume,
        settings.resume_on_start,
        settings.audio_output.as_deref().unwrap_or(""),
    );
    if let Err(error) =
        fs::create_dir_all(config_dir).and_then(|_| fs::write(config_dir.join("playback"), content))
    {
        eprintln!("Could not save playback preferences: {error}");
    }
}

pub(super) fn selected_output(settings: &Settings<'_>) -> Option<String> {
    let index = settings.get_audio_output_index();
    if index <= 0 {
        return None;
    }
    settings
        .get_audio_outputs()
        .row_data(index as usize)
        .map(|s| s.to_string())
}

pub(super) fn refresh_labels(ui: &AppWindow) {
    let outputs = ui.global::<Settings>().get_audio_outputs();
    if outputs.row_count() > 0 {
        outputs.set_row_data(0, ui.get_system_audio_output());
    }
}

pub(super) fn setup(ui: &AppWindow, config_dir: Option<PathBuf>) -> PlaybackSettings {
    let loaded = load(config_dir.as_deref());
    let devices = audio::output_devices();
    let mut labels = Vec::with_capacity(devices.len() + 1);
    labels.push(ui.get_system_audio_output());
    labels.extend(devices.iter().cloned().map(SharedString::from));

    let output_index = loaded
        .audio_output
        .as_deref()
        .and_then(|saved| devices.iter().position(|name| name == saved))
        .map_or(0, |i| (i + 1) as i32);

    let settings = ui.global::<Settings>();
    settings.set_crossfade(loaded.crossfade);
    settings.set_normalize_volume(loaded.normalize_volume);
    settings.set_resume_on_start(loaded.resume_on_start);
    settings.set_audio_outputs(Rc::new(VecModel::from(labels)).into());
    settings.set_audio_output_index(output_index);

    let weak = ui.as_weak();
    settings.on_playback_changed(move || {
        let Some(dir) = &config_dir else {
            return;
        };
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        save(
            dir,
            &PlaybackSettings {
                crossfade: state.get_crossfade(),
                normalize_volume: state.get_normalize_volume(),
                resume_on_start: state.get_resume_on_start(),
                audio_output: selected_output(&state),
            },
        );
    });
    loaded
}
