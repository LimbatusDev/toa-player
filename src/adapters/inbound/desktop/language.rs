use std::{fs, path::PathBuf};

use slint::ComponentHandle;

use super::AppWindow;

// The first language is the default, regardless of the system locale.
const LANGUAGES: [(&str, &str); 2] = [("en", "English"), ("es", "Español")];

fn select(index: usize) -> &'static str {
    let &(code, _) = LANGUAGES.get(index).unwrap_or(&LANGUAGES[0]);
    slint::select_bundled_translation(code).expect("language must be bundled with Toa");
    code
}

pub(super) fn setup(ui: &AppWindow, config_dir: Option<PathBuf>) {
    let saved = config_dir
        .as_ref()
        .and_then(|dir| fs::read_to_string(dir.join("language")).ok())
        .unwrap_or_default();
    let index = LANGUAGES
        .iter()
        .position(|&(code, _)| code == saved.trim())
        .unwrap_or(0);
    select(index);
    ui.set_languages(LANGUAGES.map(|(_, name)| name.into()).into());
    ui.set_language_index(index as i32);

    let weak = ui.as_weak();
    ui.on_language_changed(move |index| {
        let code = select(index as usize);
        if let Some(ui) = weak.upgrade() {
            super::settings::refresh_labels(&ui);
        }
        if let Some(dir) = &config_dir
            && let Err(error) =
                fs::create_dir_all(dir).and_then(|_| fs::write(dir.join("language"), code))
        {
            eprintln!("Could not save language preference: {error}");
        }
    });
}

#[test]
fn language_defaults_to_english_and_remembers_changes() {
    i_slint_backend_testing::init_no_event_loop();
    let config = tempfile::tempdir().unwrap();
    let open_window = || {
        let ui = AppWindow::new().unwrap();
        setup(&ui, Some(config.path().join("toa")));
        ui
    };

    // Simulate Slint choosing Spanish from the system locale.
    let ui = AppWindow::new().unwrap();
    slint::select_bundled_translation("es").unwrap();
    setup(&ui, Some(config.path().join("toa")));
    assert_eq!(ui.get_file_dialog_title(), "Open audio file");
    ui.invoke_language_changed(1);
    assert_eq!(ui.get_file_dialog_title(), "Abrir archivo de audio");
    assert_eq!(
        ui.invoke_decode_error("FLAC".into()),
        "No se pudo decodificar el audio: FLAC"
    );
    drop(ui);

    let ui = open_window();
    assert_eq!(ui.get_language_index(), 1);
    assert_eq!(ui.get_audio_filter(), "Archivos de audio");
    ui.invoke_language_changed(0);
    assert_eq!(ui.get_audio_filter(), "Audio files");
    assert_eq!(open_window().get_language_index(), 0);
}
