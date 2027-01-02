use std::path::PathBuf;

use slint::ComponentHandle;

use super::AppWindow;
use crate::preferences::{self, Language};

// The first language is the default, regardless of the system locale.
const LANGUAGES: [(Language, &str); 2] = [
    (Language::English, "English"),
    (Language::Spanish, "Español"),
];

fn select(index: usize) -> Language {
    let &(language, _) = LANGUAGES.get(index).unwrap_or(&LANGUAGES[0]);
    slint::select_bundled_translation(language.code()).expect("language must be bundled with Toa");
    language
}

pub(super) fn setup(ui: &AppWindow, config_dir: Option<PathBuf>) {
    let saved = preferences::load_language(config_dir.as_deref());
    let index = LANGUAGES
        .iter()
        .position(|&(language, _)| language == saved)
        .unwrap_or(0);
    select(index);
    ui.set_languages(LANGUAGES.map(|(_, name)| name.into()).into());
    ui.set_language_index(index as i32);

    let weak = ui.as_weak();
    ui.on_language_changed(move |index| {
        let language = select(index as usize);
        if let Some(ui) = weak.upgrade() {
            super::settings::refresh_labels(&ui);
            #[cfg(target_os = "macos")]
            super::window::sync_window_menu(&ui);
        }
        preferences::save_language(config_dir.as_deref(), language);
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
