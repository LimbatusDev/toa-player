use std::{path::PathBuf, rc::Rc};

use slint::{ComponentHandle, Model, SharedString, VecModel};
use toa_core::{
    domain::{EQ_BANDS, Equalizer},
    ports::outbound::AudioCapabilities,
};

use super::{AppWindow, Settings, ThemeMode};
use crate::preferences::{self, GeneralSettings, Theme};
pub use crate::preferences::{
    PlaybackSettings, load_equalizer, load_playback as load, save_equalizer,
};

pub const EQ_PRESETS: [[i32; EQ_BANDS]; 6] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],      // Flat
    [7, 8, 6, 3, 0, -1, -1, 0, 1, 1],    // Bass
    [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1],   // Vocals
    [3, 2, 1, 1, 2, 2, 3, 3, 2, 1],      // Acoustic
    [5, 4, 1, 0, -2, 2, 1, 2, 4, 5],     // Electronic
    [-4, -3, -1, 1, 2, 2, 1, 0, -2, -3], // Late night
];

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub playback: PlaybackSettings,
    pub equalizer: Equalizer,
}

impl From<Theme> for ThemeMode {
    fn from(theme: Theme) -> Self {
        match theme {
            Theme::Ink => Self::Ink,
            Theme::Warm => Self::Warm,
            Theme::System => Self::System,
        }
    }
}

impl From<ThemeMode> for Theme {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Ink => Self::Ink,
            ThemeMode::Warm => Self::Warm,
            ThemeMode::System => Self::System,
        }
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

pub(super) fn setup(
    ui: &AppWindow,
    config_dir: Option<PathBuf>,
    devices: Vec<String>,
    capabilities: AudioCapabilities,
) -> LoadedSettings {
    let mut playback = load(config_dir.as_deref());
    let mut equalizer = load_equalizer(config_dir.as_deref());
    let media_keys = preferences::load_media_keys(config_dir.as_deref());
    let general = preferences::load_general(config_dir.as_deref());

    // A backend without a device picker must leave the saved choice intact.
    let inactive_output = if capabilities.device_selection {
        None
    } else {
        playback.audio_output.take()
    };
    let output_index = playback
        .audio_output
        .as_deref()
        .and_then(|saved| devices.iter().position(|name| name == saved))
        .map_or(0, |i| (i + 1) as i32);
    let mut labels = Vec::with_capacity(devices.len() + 1);
    labels.push(ui.get_system_audio_output());
    labels.extend(devices.into_iter().map(SharedString::from));

    if output_index == 0 {
        // A saved device may have been unplugged since the last session.
        playback.audio_output = None;
    }

    let mut band_ints = [0_i32; EQ_BANDS];
    for (i, &v) in equalizer.bands.iter().enumerate() {
        band_ints[i] = (v.round() as i32).clamp(-12, 12);
    }

    let settings = ui.global::<Settings>();
    settings.set_supports_crossfade(capabilities.crossfade);
    settings.set_supports_equalizer(capabilities.equalizer);
    settings.set_supports_normalization(capabilities.normalization);
    settings.set_supports_device_selection(capabilities.device_selection);
    settings.set_supports_spectrum(capabilities.spectrum);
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
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        preferences::save_playback(
            playback_dir.as_deref(),
            &PlaybackSettings {
                crossfade: state.get_crossfade(),
                normalize_volume: state.get_normalize_volume(),
                resume_on_start: state.get_resume_on_start(),
                audio_output: inactive_output
                    .clone()
                    .or_else(|| output_at(&state, state.get_audio_output_index())),
            },
        );
    });
    let weak = ui.as_weak();
    let shortcuts_dir = config_dir.clone();
    settings.on_shortcuts_changed(move || {
        preferences::save_media_keys(
            shortcuts_dir.as_deref(),
            weak.unwrap().global::<Settings>().get_media_keys(),
        );
    });
    let weak = ui.as_weak();
    settings.on_general_changed(move || {
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        preferences::save_general(
            config_dir.as_deref(),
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
    // Keep the stored values in Settings, but only activate supported effects.
    if !capabilities.crossfade {
        playback.crossfade = 0;
    }
    playback.normalize_volume &= capabilities.normalization;
    equalizer.enabled &= capabilities.equalizer;
    LoadedSettings {
        playback,
        equalizer,
    }
}

#[test]
fn changing_resume_preserves_unavailable_audio_preferences() {
    let ui = super::tests::test_window();
    let temp = tempfile::tempdir().unwrap();
    let dir = Some(temp.path());
    let mut playback = PlaybackSettings {
        crossfade: 8,
        normalize_volume: true,
        resume_on_start: true,
        audio_output: Some("Speakers".into()),
    };
    preferences::save_playback(dir, &playback);
    let eq = Equalizer {
        enabled: true,
        ..Equalizer::default()
    };
    save_equalizer(dir, &eq);

    let loaded = setup(
        &ui,
        Some(temp.path().to_owned()),
        Vec::new(),
        AudioCapabilities::default(),
    );
    assert_eq!(loaded.playback, PlaybackSettings::default());
    assert!(!loaded.equalizer.enabled);
    let state = ui.global::<Settings>();
    state.set_resume_on_start(false);
    state.invoke_playback_changed();
    playback.resume_on_start = false;
    assert_eq!(load(dir), playback);
    assert_eq!(load_equalizer(dir), eq);
}
