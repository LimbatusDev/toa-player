use super::super::{
    DesktopError, Settings, SettingsTab, SystemCommand, catalog::model, settings, tray,
};
use super::*;
use toa_core::ports::inbound::Command;

#[test]
fn disabling_media_keys_preserves_tray_controls() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let player = test_player(dir.path());
    let (controller, work, _rx) = test_controller(&ui, &player);
    ui.global::<Settings>().set_media_keys(false);
    controller.handle(Event::System(SystemCommand::Playback(Command::Toggle)));
    assert!(work.try_recv().is_err());
    for (id, expected) in [
        ("toa.toggle", Command::Toggle),
        ("toa.previous", Command::Previous),
        ("toa.next", Command::Next),
    ] {
        controller.handle(tray::menu_event(id).unwrap());
        assert!(matches!(work.try_recv(), Ok(Job::Execute(cmd)) if cmd == expected));
    }
    ui.global::<Settings>().set_media_keys(true);
    ui.global::<Settings>().set_supports_mpris(true);
    ui.global::<Settings>().set_mpris(false);
    controller.handle(Event::System(SystemCommand::Playback(Command::Toggle)));
    assert!(work.try_recv().is_err());
    ui.global::<Settings>().set_mpris(true);
    controller.handle(Event::System(SystemCommand::Playback(Command::Toggle)));
    assert!(matches!(work.try_recv(), Ok(Job::Execute(Command::Toggle))));
}

#[test]
fn equalizer_edits_apply_immediately_and_save_after_idle_or_on_exit() {
    use toa_core::domain::{EQ_FREQUENCIES_HZ, Equalizer};
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    settings::setup(
        &ui,
        Some(dir.path().into()),
        Default::default(),
        vec![],
        Default::default(),
    );
    let player = test_player(dir.path());
    let (controller, work, _rx) = test_controller(&ui, &player);
    let state = ui.global::<Settings>();
    assert!(state.get_eq_frequencies().iter().eq(EQ_FREQUENCIES_HZ));
    assert_eq!(state.get_eq_max_gain(), Equalizer::MAX_GAIN_DB);
    assert_eq!(
        state.get_eq_presets().row_count(),
        settings::EQ_PRESETS.len()
    );
    let advance = |ms| {
        mock_elapsed_time(Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
    };
    for db in [1, 2, 3] {
        state.invoke_eq_band_changed(0, db);
        assert!(
            matches!(work.try_recv(), Ok(Job::Execute(Command::SetEqualizer(eq))) if eq.bands[0] == db as f32)
        );
        advance(200);
        assert!(!dir.path().join("equalizer").exists());
    }
    advance(101);
    assert_eq!(settings::load_equalizer(Some(dir.path())).bands[0], 3.0);
    state.invoke_eq_preset_selected(1);
    controller.flush_equalizer();
    assert_eq!(
        settings::load_equalizer(Some(dir.path())),
        settings::current_equalizer(&state)
    );
    assert!(!controller.equalizer_save.running());
    state.invoke_eq_band_changed(0, i32::MAX);
    assert_eq!(
        state.get_eq_bands().row_data(0),
        Some(Equalizer::MAX_GAIN_DB)
    );
    assert_eq!(state.get_eq_preset(), -1);
}

#[test]
fn output_discovery_runs_only_while_the_picker_is_visible() {
    let ui = test_window();
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let settings = ui.global::<Settings>();
    settings.on_refresh_outputs(move || count.set(count.get() + 1));
    settings.set_supports_device_selection(true);
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(-1);
    ui.show().unwrap();
    ui.set_window_shown(true);
    nav.invoke_go(Screen::Settings);
    nav.set_settings_tab(SettingsTab::Playback);
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.get(), 1);
    mock_elapsed_time(Duration::from_secs(3));
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.get(), 2);
    nav.invoke_go(Screen::Library);
    slint::platform::update_timers_and_animations();
    mock_elapsed_time(Duration::from_secs(3));
    slint::platform::update_timers_and_animations();
    assert_eq!(calls.get(), 2);
}

#[test]
fn output_selection_is_saved_only_after_the_worker_confirms_it() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    use toa_core::ports::outbound::AudioOutput;
    settings::setup(
        &ui,
        Some(config.clone()),
        Default::default(),
        vec![],
        RodioOutput::default().capabilities(),
    );
    let state = ui.global::<Settings>();
    state.set_audio_outputs(model(vec![
        "Default".into(),
        "Missing Toa test device".into(),
    ]));
    let player = test_player(dir.path());
    let (controller, work, rx) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    state.invoke_audio_output_changed(1);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    let mut failed = false;
    for event in rx.try_iter() {
        match event {
            Event::Error(DesktopError::Playback(_)) => failed = true,
            Event::OutputSelected(_) => panic!("failed selection was acknowledged"),
            event => controller.handle(event),
        }
    }
    assert!(failed);
    assert_eq!(state.get_audio_output_index(), 0);
    assert!(!config.join("playback").exists());
    // A USB device can arrive while an earlier switch is in flight.
    controller.handle(Event::Outputs(vec!["USB".into(), "Speakers".into()]));
    controller.handle(Event::OutputSelected(Some("Speakers".into())));
    assert_eq!(state.get_audio_output_index(), 2);
    controller.handle(Event::Outputs(vec!["Speakers".into()]));
    assert_eq!(state.get_audio_output_index(), 1);
    controller.handle(Event::Outputs(vec!["USB".into()]));
    assert!(state.get_audio_output_unavailable());
    state.invoke_playback_changed();
    assert_eq!(
        settings::load(Some(&config)).audio_output.as_deref(),
        Some("Speakers")
    );
    controller.handle(Event::Outputs(vec!["Speakers".into(), "USB".into()]));
    assert!(!state.get_audio_output_unavailable());
    assert_eq!(state.get_audio_output_index(), 1);
    assert_eq!(state.get_audio_outputs().row_count(), 3);
    assert_eq!(
        state.get_audio_outputs().row_data(0).unwrap(),
        ui.get_system_audio_output()
    );
}
