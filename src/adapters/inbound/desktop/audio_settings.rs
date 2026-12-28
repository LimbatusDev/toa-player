use super::{AppWindow, Controller, Event, Sender, Settings, settings, worker::Job};
use slint::{ComponentHandle, Model};
use std::{rc::Rc, time::Duration};
use toa_core::{
    domain::{EQ_BANDS, Equalizer},
    ports::inbound::Command,
};

pub(super) fn bind_discovery(ui: &AppWindow, sender: Sender, devices: fn() -> Option<Vec<String>>) {
    // Some hosts probe each device. Coalesce refreshes off both the event loop
    // and the playback worker, and keep the last list if enumeration fails.
    let (requests, pending) = std::sync::mpsc::sync_channel(1);
    ui.global::<Settings>().on_refresh_outputs(move || {
        let _ = requests.try_send(());
    });
    std::thread::spawn(move || {
        for () in pending {
            if let Some(outputs) = devices() {
                sender.send(Event::Outputs(outputs));
            }
        }
    });
}

impl Controller {
    pub(super) fn flush_equalizer(&self) {
        if self.equalizer_save.running() {
            self.equalizer_save.stop();
            self.ui().global::<Settings>().invoke_save_equalizer();
        }
    }

    pub(super) fn bind_audio(self: &Rc<Self>, ui: &AppWindow) {
        let playback_settings = ui.global::<Settings>();
        let c = self.clone();
        playback_settings.on_normalization_changed(move |enabled| {
            c.execute(Command::SetNormalization(enabled));
        });
        let c = self.clone();
        playback_settings.on_crossfade_changed(move |seconds| {
            c.execute(Command::SetCrossfade(Duration::from_secs(
                seconds.max(0) as u64
            )));
        });
        let c = self.clone();
        playback_settings.on_audio_output_changed(move |index| {
            let device = settings::output_at(&c.ui().global::<Settings>(), index);
            if index == 0 || device.is_some() {
                c.submit(Job::SelectOutput(device));
            }
        });
        let c = self.clone();
        playback_settings.on_eq_changed(move || {
            let ui = c.ui();
            let eq = settings::current_equalizer(&ui.global::<Settings>());
            c.execute(Command::SetEqualizer(eq));
            let weak = ui.as_weak();
            c.equalizer_save.start(
                slint::TimerMode::SingleShot,
                Duration::from_millis(300),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.global::<Settings>().invoke_save_equalizer();
                    }
                },
            );
        });
        let c = self.clone();
        playback_settings.on_eq_preset_selected(move |index| {
            let Some((_, preset)) = settings::EQ_PRESETS.get(index as usize) else {
                return;
            };
            let ui = c.ui();
            let state = ui.global::<Settings>();
            state.set_eq_preset(index);
            let bands = state.get_eq_bands();
            for (i, &db) in preset.iter().enumerate() {
                if i < bands.row_count() {
                    bands.set_row_data(i, db);
                }
            }
            state.invoke_eq_changed();
        });
        let c = self.clone();
        playback_settings.on_eq_band_changed(move |band, db| {
            let ui = c.ui();
            let state = ui.global::<Settings>();
            let bands = state.get_eq_bands();
            let idx = band as usize;
            let clamped = Equalizer::clamp_db(db);
            if idx >= bands.row_count() || bands.row_data(idx) == Some(clamped) {
                return;
            }
            bands.set_row_data(idx, clamped);
            let mut values = [0_i32; EQ_BANDS];
            for (i, slot) in values.iter_mut().enumerate() {
                *slot = bands.row_data(i).unwrap_or(0);
            }
            state.set_eq_preset(settings::matching_preset(&values));
            state.invoke_eq_changed();
        });
    }
}
