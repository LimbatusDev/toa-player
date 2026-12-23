use std::{
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use slint::{ComponentHandle, Model, SharedString, VecModel};
use toa_core::domain::{EQ_BANDS, Equalizer};

use super::{AppWindow, Settings};
use crate::adapters::outbound::audio;

pub const EQ_PRESETS: [[i32; EQ_BANDS]; 6] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],      // Flat
    [7, 8, 6, 3, 0, -1, -1, 0, 1, 1],    // Bass
    [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1],   // Vocals
    [3, 2, 1, 1, 2, 2, 3, 3, 2, 1],      // Acoustic
    [5, 4, 1, 0, -2, 2, 1, 2, 4, 5],     // Electronic
    [-4, -3, -1, 1, 2, 2, 1, 0, -2, -3], // Late night
];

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

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub playback: PlaybackSettings,
    pub equalizer: Equalizer,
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

pub fn load_equalizer(config_dir: Option<&Path>) -> Equalizer {
    let mut eq = Equalizer::default();
    let Some(text) = config_dir.and_then(|dir| fs::read_to_string(dir.join("equalizer")).ok())
    else {
        return eq;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "enabled" => eq.enabled = value.trim() == "true",
            "prevent_clipping" => eq.prevent_clipping = value.trim() != "false",
            "bands" => {
                for (i, part) in value.split(',').take(EQ_BANDS).enumerate() {
                    if let Ok(db) = part.trim().parse::<i32>() {
                        eq.bands[i] = db.clamp(-12, 12) as f32;
                    }
                }
            }
            _ => {}
        }
    }
    eq
}

pub(super) fn save_equalizer(config_dir: Option<&Path>, eq: &Equalizer) {
    let Some(dir) = config_dir else {
        return;
    };
    let bands = eq
        .bands
        .iter()
        .map(|v| (v.round() as i32).clamp(-12, 12).to_string())
        .collect::<Vec<_>>()
        .join(",");
    let content = format!(
        "enabled={}\nprevent_clipping={}\nbands={}\n",
        eq.enabled, eq.prevent_clipping, bands,
    );
    if let Err(error) =
        fs::create_dir_all(dir).and_then(|_| fs::write(dir.join("equalizer"), content))
    {
        eprintln!("Could not save equalizer preferences: {error}");
    }
}

pub(super) fn matching_preset(bands: &[i32; EQ_BANDS]) -> i32 {
    EQ_PRESETS
        .iter()
        .position(|preset| preset == bands)
        .map_or(-1, |i| i as i32)
}

pub(super) fn current_equalizer(settings: &Settings<'_>) -> Equalizer {
    let model = settings.get_eq_bands();
    let mut bands = [0.0; EQ_BANDS];
    for (i, slot) in bands.iter_mut().enumerate() {
        *slot = model.row_data(i).unwrap_or(0).clamp(-12, 12) as f32;
    }
    Equalizer {
        enabled: settings.get_eq_enabled(),
        prevent_clipping: settings.get_eq_prevent_clipping(),
        bands,
    }
}

pub(super) fn output_at(settings: &Settings<'_>, index: i32) -> Option<String> {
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

fn load_media_keys(config_dir: Option<&Path>) -> bool {
    config_dir
        .and_then(|dir| fs::read_to_string(dir.join("shortcuts")).ok())
        .and_then(|text| {
            text.lines().find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == "media_keys").then(|| value.trim() != "false")
            })
        })
        .unwrap_or(true)
}

fn save_media_keys(config_dir: &Path, enabled: bool) {
    if let Err(error) = fs::create_dir_all(config_dir).and_then(|_| {
        fs::write(
            config_dir.join("shortcuts"),
            format!("media_keys={enabled}\n"),
        )
    }) {
        eprintln!("Could not save shortcut preferences: {error}");
    }
}

struct GeneralSettings {
    open_on_startup: bool,
    keep_playing_on_close: bool,
    hide_from_dock: bool,
    mini_player_on_top: bool,
    notify_track_change: bool,
    auto_update: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            open_on_startup: false,
            keep_playing_on_close: true,
            hide_from_dock: false,
            mini_player_on_top: true,
            notify_track_change: false,
            auto_update: true,
        }
    }
}

fn load_general(config_dir: Option<&Path>) -> GeneralSettings {
    let mut general = GeneralSettings::default();
    let Some(text) = config_dir.and_then(|dir| fs::read_to_string(dir.join("general")).ok()) else {
        return general;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "open_on_startup" => general.open_on_startup = value.trim() == "true",
            "keep_playing_on_close" => general.keep_playing_on_close = value.trim() != "false",
            "hide_from_dock" => general.hide_from_dock = value.trim() == "true",
            "mini_player_on_top" => general.mini_player_on_top = value.trim() != "false",
            "notify_track_change" => general.notify_track_change = value.trim() == "true",
            "auto_update" => general.auto_update = value.trim() != "false",
            _ => {}
        }
    }
    general
}

fn save_general(config_dir: &Path, general: &GeneralSettings) {
    let content = format!(
        "open_on_startup={}\nkeep_playing_on_close={}\nhide_from_dock={}\nmini_player_on_top={}\nnotify_track_change={}\nauto_update={}\n",
        general.open_on_startup,
        general.keep_playing_on_close,
        general.hide_from_dock,
        general.mini_player_on_top,
        general.notify_track_change,
        general.auto_update,
    );
    if let Err(error) =
        fs::create_dir_all(config_dir).and_then(|_| fs::write(config_dir.join("general"), content))
    {
        eprintln!("Could not save general preferences: {error}");
    }
}

pub(super) fn setup(ui: &AppWindow, config_dir: Option<PathBuf>) -> LoadedSettings {
    let mut playback = load(config_dir.as_deref());
    let equalizer = load_equalizer(config_dir.as_deref());
    let media_keys = load_media_keys(config_dir.as_deref());
    let general = load_general(config_dir.as_deref());
    let devices = audio::output_devices();
    let mut labels = Vec::with_capacity(devices.len() + 1);
    labels.push(ui.get_system_audio_output());
    labels.extend(devices.iter().cloned().map(SharedString::from));

    let output_index = playback
        .audio_output
        .as_deref()
        .and_then(|saved| devices.iter().position(|name| name == saved))
        .map_or(0, |i| (i + 1) as i32);

    if output_index == 0 {
        // A saved device may have been unplugged since the last session.
        playback.audio_output = None;
    }

    let mut band_ints = [0_i32; EQ_BANDS];
    for (i, &v) in equalizer.bands.iter().enumerate() {
        band_ints[i] = (v.round() as i32).clamp(-12, 12);
    }

    let settings = ui.global::<Settings>();
    settings.set_crossfade(playback.crossfade);
    settings.set_normalize_volume(playback.normalize_volume);
    settings.set_resume_on_start(playback.resume_on_start);
    settings.set_audio_outputs(Rc::new(VecModel::from(labels)).into());
    settings.set_audio_output_index(output_index);
    settings.set_eq_enabled(equalizer.enabled);
    settings.set_eq_prevent_clipping(equalizer.prevent_clipping);
    settings.set_eq_preset(matching_preset(&band_ints));
    settings.set_eq_bands(Rc::new(VecModel::from(band_ints.to_vec())).into());
    settings.set_is_macos(cfg!(target_os = "macos"));
    settings.set_media_keys(media_keys);
    settings.set_open_on_startup(general.open_on_startup);
    settings.set_keep_playing_on_close(general.keep_playing_on_close);
    settings.set_hide_from_dock(general.hide_from_dock);
    settings.set_mini_player_on_top(general.mini_player_on_top);
    settings.set_notify_track_change(general.notify_track_change);
    settings.set_auto_update(general.auto_update);

    let weak = ui.as_weak();
    let playback_dir = config_dir.clone();
    settings.on_playback_changed(move || {
        let Some(dir) = &playback_dir else {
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
                audio_output: output_at(&state, state.get_audio_output_index()),
            },
        );
    });
    let weak = ui.as_weak();
    let shortcuts_dir = config_dir.clone();
    settings.on_shortcuts_changed(move || {
        let Some(dir) = &shortcuts_dir else {
            return;
        };
        save_media_keys(dir, weak.unwrap().global::<Settings>().get_media_keys());
    });
    let weak = ui.as_weak();
    settings.on_general_changed(move || {
        let Some(dir) = &config_dir else {
            return;
        };
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        save_general(
            dir,
            &GeneralSettings {
                open_on_startup: state.get_open_on_startup(),
                keep_playing_on_close: state.get_keep_playing_on_close(),
                hide_from_dock: state.get_hide_from_dock(),
                mini_player_on_top: state.get_mini_player_on_top(),
                notify_track_change: state.get_notify_track_change(),
                auto_update: state.get_auto_update(),
            },
        );
    });
    let weak = ui.as_weak();
    settings.on_check_updates(move || {
        weak.unwrap().global::<super::Music>().invoke_github();
    });
    LoadedSettings {
        playback,
        equalizer,
    }
}
