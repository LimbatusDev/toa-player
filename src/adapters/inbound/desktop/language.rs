use std::{fs, path::PathBuf};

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
    let index = LANGUAGES.iter().position(|&(code, _)| code == saved.trim()).unwrap_or(0);
    select(index);
    ui.set_languages(LANGUAGES.map(|(_, name)| name.into()).into());
    ui.set_language_index(index as i32);

    ui.on_language_changed(move |index| {
        let code = select(index as usize);
        if let Some(dir) = &config_dir
            && let Err(error) = fs::create_dir_all(dir).and_then(|_| fs::write(dir.join("language"), code))
        {
            eprintln!("Could not save language preference: {error}");
        }
    });
}
