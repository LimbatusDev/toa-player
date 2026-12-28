use std::{path::PathBuf, rc::Rc};

use slint::{ComponentHandle, Model, SharedString, VecModel};
use toa_core::{
    domain::{EQ_BANDS, EQ_FREQUENCIES_HZ, Equalizer},
    ports::outbound::AudioCapabilities,
};

use super::{AppWindow, EqPreset, Nav, Screen, Settings, catalog::model, show_error};
use crate::preferences::{self, GeneralSettings, PodcastSettings};
pub use crate::preferences::{
    PlaybackSettings, load_equalizer, load_playback as load, save_equalizer,
};

pub(super) const EQ_PRESETS: &[(EqPreset, [i32; EQ_BANDS])] = &[
    (EqPreset::Flat, [0; EQ_BANDS]),
    (EqPreset::Bass, [7, 8, 6, 3, 0, -1, -1, 0, 1, 1]),
    (EqPreset::Vocals, [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1]),
    (EqPreset::Acoustic, [3, 2, 1, 1, 2, 2, 3, 3, 2, 1]),
    (EqPreset::Electronic, [5, 4, 1, 0, -2, 2, 1, 2, 4, 5]),
    (EqPreset::LateNight, [-4, -3, -1, 1, 2, 2, 1, 0, -2, -3]),
];

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub playback: PlaybackSettings,
    pub equalizer: Equalizer,
}

pub(super) fn matching_preset(bands: &[i32; EQ_BANDS]) -> i32 {
    EQ_PRESETS
        .iter()
        .position(|(_, preset)| preset == bands)
        .map_or(-1, |i| i as i32)
}

pub(super) fn current_equalizer(settings: &Settings<'_>) -> Equalizer {
    let model = settings.get_eq_bands();
    let mut bands = [0.0; EQ_BANDS];
    for (i, slot) in bands.iter_mut().enumerate() {
        *slot = Equalizer::clamp_db(model.row_data(i).unwrap_or(0)) as f32;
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

pub(super) fn refresh_outputs(ui: &AppWindow, devices: Vec<String>) {
    let settings = ui.global::<Settings>();
    let selected = output_at(&settings, settings.get_audio_output_index());
    set_outputs(ui, devices, selected.as_deref());
}

pub(super) fn confirm_output(ui: &AppWindow, selected: Option<String>) {
    let settings = ui.global::<Settings>();
    let outputs = settings.get_audio_outputs();
    let count = outputs.row_count() - usize::from(settings.get_audio_output_unavailable());
    let devices = outputs
        .iter()
        .take(count)
        .skip(1)
        .map(|s| s.to_string())
        .collect();
    set_outputs(ui, devices, selected.as_deref());
    settings.set_preferred_output(selected.unwrap_or_default().into());
    settings.invoke_playback_changed();
}

fn set_outputs(ui: &AppWindow, mut devices: Vec<String>, selected: Option<&str>) {
    let settings = ui.global::<Settings>();
    let mut unavailable = false;
    let index = selected.map_or(0, |name| {
        if let Some(i) = devices.iter().position(|d| d == name) {
            i + 1
        } else {
            // Keep the confirmed route until a switch succeeds. Never redirect
            // playback or overwrite the preference on a transient disconnect.
            unavailable = true;
            devices.push(name.to_owned());
            devices.len()
        }
    });
    let labels = std::iter::once(ui.get_system_audio_output())
        .chain(devices.into_iter().map(SharedString::from))
        .collect::<Vec<_>>();
    if !settings
        .get_audio_outputs()
        .iter()
        .eq(labels.iter().cloned())
    {
        settings.set_audio_outputs(Rc::new(VecModel::from(labels)).into());
    }
    settings.set_audio_output_index(index as i32);
    settings.set_audio_output_unavailable(unavailable);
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
    general: GeneralSettings,
    devices: Vec<String>,
    capabilities: AudioCapabilities,
) -> LoadedSettings {
    let mut playback = load(config_dir.as_deref());
    let mut equalizer = load_equalizer(config_dir.as_deref());
    let media_keys = preferences::load_media_keys(config_dir.as_deref());
    let podcasts = preferences::load_podcasts(config_dir.as_deref());

    // The active route can fall back to the system device at startup. Only a
    // confirmed switch may replace the user's saved preference.
    let settings = ui.global::<Settings>();
    settings.set_preferred_output(playback.audio_output.as_deref().unwrap_or_default().into());
    playback.audio_output = playback
        .audio_output
        .filter(|name| capabilities.device_selection && devices.contains(name));
    set_outputs(ui, devices, playback.audio_output.as_deref());

    let mut band_ints = [0_i32; EQ_BANDS];
    for (i, &v) in equalizer.bands.iter().enumerate() {
        band_ints[i] = Equalizer::clamp_db(v.round() as i32);
    }

    settings.set_supports_crossfade(capabilities.crossfade);
    settings.set_supports_equalizer(capabilities.equalizer);
    settings.set_supports_normalization(capabilities.normalization);
    settings.set_supports_device_selection(capabilities.device_selection);
    settings.set_supports_spectrum(capabilities.spectrum);
    settings.set_crossfade(playback.crossfade);
    settings.set_normalize_volume(playback.normalize_volume);
    settings.set_resume_on_start(playback.resume_on_start);
    settings.set_eq_enabled(equalizer.enabled);
    settings.set_eq_frequencies(model(EQ_FREQUENCIES_HZ.to_vec()));
    settings.set_eq_max_gain(Equalizer::MAX_GAIN_DB);
    settings.set_eq_presets(model(
        EQ_PRESETS.iter().map(|(preset, _)| *preset).collect(),
    ));
    settings.set_eq_prevent_clipping(equalizer.prevent_clipping);
    settings.set_eq_preset(matching_preset(&band_ints));
    settings.set_eq_bands(model(band_ints.to_vec()));
    settings.set_is_macos(cfg!(target_os = "macos"));
    settings.set_supports_mpris(cfg!(target_os = "linux"));
    settings.set_mpris(general.mpris);
    settings.set_offline(general.offline);
    settings.set_media_keys(media_keys);
    settings.set_podcasts_enabled(podcasts.enabled);
    settings.set_podcast_download_dir(
        podcasts
            .resolved_download_dir()
            .to_string_lossy()
            .into_owned()
            .into(),
    );
    settings.set_podcast_refresh_index(podcasts.refresh_index());
    settings.set_keep_playing_on_close(general.keep_playing_on_close);
    settings.set_hide_from_dock(general.hide_from_dock);
    settings.set_mini_player_on_top(general.mini_player_on_top);
    settings.set_use_xwayland(general.use_xwayland);

    let weak = ui.as_weak();
    let equalizer_dir = config_dir.clone();
    settings.on_save_equalizer(move || {
        let eq = current_equalizer(&weak.unwrap().global::<Settings>());
        save_equalizer(equalizer_dir.as_deref(), &eq);
    });
    let weak = ui.as_weak();
    let playback_dir = config_dir.clone();
    settings.on_playback_changed(move || {
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        let preferred = state.get_preferred_output();
        preferences::save_playback(
            playback_dir.as_deref(),
            &PlaybackSettings {
                crossfade: state.get_crossfade(),
                normalize_volume: state.get_normalize_volume(),
                resume_on_start: state.get_resume_on_start(),
                audio_output: (!preferred.is_empty()).then(|| preferred.to_string()),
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
    let podcasts_dir = config_dir.clone();
    settings.on_podcasts_settings_changed(move || {
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        let enabled = state.get_podcasts_enabled();
        let dir_text = state.get_podcast_download_dir();
        let download_dir = (!dir_text.is_empty()).then(|| PathBuf::from(dir_text.as_str()));
        let refresh_interval_minutes =
            preferences::podcast_refresh_from_index(state.get_podcast_refresh_index());
        preferences::save_podcasts(
            podcasts_dir.as_deref(),
            &PodcastSettings {
                enabled,
                download_dir,
                refresh_interval_minutes,
            },
        );
        if !enabled {
            let nav = ui.global::<Nav>();
            if nav.get_screen() == Screen::Podcasts {
                nav.invoke_go(Screen::Listen);
            }
        }
    });
    let weak = ui.as_weak();
    settings.on_choose_podcast_folder(move || {
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        let current = PathBuf::from(state.get_podcast_download_dir().as_str());
        let mut dialog = rfd::FileDialog::new();
        if current.is_dir() {
            dialog = dialog.set_directory(&current);
        }
        if let Some(chosen) = dialog.pick_folder() {
            state.set_podcast_download_dir(chosen.to_string_lossy().into_owned().into());
            state.invoke_podcasts_settings_changed();
        }
    });
    let weak = ui.as_weak();
    settings.on_general_changed(move || {
        let ui = weak.unwrap();
        let state = ui.global::<Settings>();
        if let Err(error) = preferences::save_general(
            config_dir.as_deref(),
            &GeneralSettings {
                keep_playing_on_close: state.get_keep_playing_on_close(),
                hide_from_dock: state.get_hide_from_dock(),
                mini_player_on_top: state.get_mini_player_on_top(),
                use_xwayland: state.get_use_xwayland(),
                mpris: state.get_mpris(),
                offline: state.get_offline(),
                // Preserve legacy options that have no implementation yet.
                ..general
            },
        ) {
            show_error(format!(
                "Could not save settings. Changes apply only until you quit: {error}"
            ));
        }
    });
    settings.on_check_updates(|| {
        if let Err(error) =
            crate::network::open("https://github.com/LimbatusDev/toa-player/releases")
        {
            show_error(error.to_string());
        }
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
fn startup_fallback_preserves_the_device_until_an_explicit_switch() {
    let ui = super::tests::test_window();
    let temp = tempfile::tempdir().unwrap();
    let dir = Some(temp.path());
    preferences::save_playback(
        dir,
        &PlaybackSettings {
            audio_output: Some("USB DAC".into()),
            ..Default::default()
        },
    );
    let loaded = setup(
        &ui,
        Some(temp.path().to_owned()),
        GeneralSettings::default(),
        vec!["Speakers".into()],
        AudioCapabilities {
            device_selection: true,
            ..Default::default()
        },
    );
    assert!(loaded.playback.audio_output.is_none());
    let state = ui.global::<Settings>();
    assert_eq!(state.get_audio_output_index(), 0);
    state.set_resume_on_start(false);
    state.invoke_playback_changed();
    assert_eq!(load(dir).audio_output.as_deref(), Some("USB DAC"));
    confirm_output(&ui, None);
    assert_eq!(load(dir).audio_output, None);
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
        GeneralSettings::default(),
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
