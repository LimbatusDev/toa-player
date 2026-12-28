//! Toa's per-user preferences. Each file can be updated independently.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use toa_core::domain::{EQ_BANDS, Equalizer};

fn read(dir: Option<&Path>, name: &str) -> Option<String> {
    fs::read_to_string(dir?.join(name)).ok()
}

fn write(dir: Option<&Path>, name: &str, content: &str) {
    let Some(dir) = dir else { return };
    if let Err(error) = save(dir, name, content.as_bytes()) {
        eprintln!("Could not save {name} preferences: {error}");
    }
}

pub(crate) fn save(dir: &Path, name: &str, content: &[u8]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(content)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name))?;
    Ok(())
}

fn entries(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        Some((key.trim(), value.trim()))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

pub fn load_playback(dir: Option<&Path>) -> PlaybackSettings {
    let mut settings = PlaybackSettings::default();
    for (key, value) in entries(&read(dir, "playback").unwrap_or_default()) {
        match key {
            "crossfade" => {
                if let Ok(seconds) = value.parse::<i32>() {
                    settings.crossfade = seconds.clamp(0, 12);
                }
            }
            "normalize_volume" => settings.normalize_volume = value == "true",
            "resume_on_start" => settings.resume_on_start = value != "false",
            "audio_output" => {
                settings.audio_output = (!value.is_empty()).then(|| value.to_owned());
            }
            _ => {}
        }
    }
    settings
}

pub fn save_playback(dir: Option<&Path>, settings: &PlaybackSettings) {
    let content = format!(
        "crossfade={}\nnormalize_volume={}\nresume_on_start={}\naudio_output={}\n",
        settings.crossfade.clamp(0, 12),
        settings.normalize_volume,
        settings.resume_on_start,
        settings.audio_output.as_deref().unwrap_or(""),
    );
    write(dir, "playback", &content);
}

pub fn load_equalizer(dir: Option<&Path>) -> Equalizer {
    let mut eq = Equalizer::default();
    for (key, value) in entries(&read(dir, "equalizer").unwrap_or_default()) {
        match key {
            "enabled" => eq.enabled = value == "true",
            "prevent_clipping" => eq.prevent_clipping = value != "false",
            "bands" => {
                for (i, part) in value.split(',').take(EQ_BANDS).enumerate() {
                    if let Ok(db) = part.trim().parse::<i32>() {
                        eq.bands[i] = Equalizer::clamp_db(db) as f32;
                    }
                }
            }
            _ => {}
        }
    }
    eq
}

pub fn save_equalizer(dir: Option<&Path>, eq: &Equalizer) {
    let bands = eq
        .bands
        .iter()
        .map(|v| Equalizer::clamp_db(v.round() as i32).to_string())
        .collect::<Vec<_>>()
        .join(",");
    let content = format!(
        "enabled={}\nprevent_clipping={}\nbands={}\n",
        eq.enabled, eq.prevent_clipping, bands,
    );
    write(dir, "equalizer", &content);
}

pub fn load_media_keys(dir: Option<&Path>) -> bool {
    entries(&read(dir, "shortcuts").unwrap_or_default())
        .find_map(|(key, value)| (key == "media_keys").then_some(value != "false"))
        .unwrap_or(true)
}

pub fn save_media_keys(dir: Option<&Path>, enabled: bool) {
    write(dir, "shortcuts", &format!("media_keys={enabled}\n"));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GeneralSettings {
    pub open_on_startup: bool,
    pub keep_playing_on_close: bool,
    pub hide_from_dock: bool,
    pub mini_player_on_top: bool,
    pub use_xwayland: bool,
    pub mpris: bool,
    pub offline: bool,
    pub notify_track_change: bool,
    pub auto_update: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            open_on_startup: false,
            keep_playing_on_close: true,
            hide_from_dock: false,
            mini_player_on_top: true,
            use_xwayland: false,
            mpris: true,
            offline: false,
            notify_track_change: false,
            auto_update: true,
        }
    }
}

pub fn load_general(dir: Option<&Path>) -> GeneralSettings {
    let mut general = GeneralSettings::default();
    let Some(dir) = dir else { return general };
    let content = match fs::read_to_string(dir.join("general")) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return general,
        Err(error) => {
            // A temporary read failure must not silently re-enable sharing.
            eprintln!("Cannot read general settings: {error}");
            general.offline = true;
            general.mpris = false;
            return general;
        }
    };
    for (key, value) in entries(&content) {
        match key {
            "open_on_startup" => general.open_on_startup = value == "true",
            "keep_playing_on_close" => general.keep_playing_on_close = value != "false",
            "hide_from_dock" => general.hide_from_dock = value == "true",
            "mini_player_on_top" => general.mini_player_on_top = value != "false",
            "use_xwayland" => general.use_xwayland = value == "true",
            "mpris" => general.mpris = value != "false",
            "offline" => general.offline = value == "true",
            "notify_track_change" => general.notify_track_change = value == "true",
            "auto_update" => general.auto_update = value != "false",
            _ => {}
        }
    }
    general
}

pub fn save_general(dir: Option<&Path>, general: &GeneralSettings) -> std::io::Result<()> {
    let content = format!(
        "open_on_startup={}\nkeep_playing_on_close={}\nhide_from_dock={}\nmini_player_on_top={}\nuse_xwayland={}\nmpris={}\noffline={}\nnotify_track_change={}\nauto_update={}\n",
        general.open_on_startup,
        general.keep_playing_on_close,
        general.hide_from_dock,
        general.mini_player_on_top,
        general.use_xwayland,
        general.mpris,
        general.offline,
        general.notify_track_change,
        general.auto_update,
    );
    let dir = dir.ok_or_else(|| std::io::Error::other("No configuration directory"))?;
    save(dir, "general", content.as_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    English,
    Spanish,
}

impl Language {
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Spanish => "es",
        }
    }
}

pub fn load_language(dir: Option<&Path>) -> Language {
    match read(dir, "language").as_deref().map(str::trim) {
        Some("es") => Language::Spanish,
        _ => Language::English,
    }
}

pub fn save_language(dir: Option<&Path>, language: Language) {
    write(dir, "language", language.code());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Ink,
    Warm,
    System,
}

/// A missing welcome file means onboarding hasn't finished yet.
pub fn load_theme(dir: Option<&Path>) -> Option<Theme> {
    Some(match read(dir, "welcome")?.as_str() {
        "ink" => Theme::Ink,
        "warm" => Theme::Warm,
        _ => Theme::System,
    })
}

pub fn save_theme(dir: Option<&Path>, theme: Theme) {
    let name = match theme {
        Theme::Ink => "ink",
        Theme::Warm => "warm",
        Theme::System => "system",
    };
    write(dir, "welcome", name);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowLayout {
    pub main: Option<WindowFrame>,
    pub mini: Option<WindowFrame>,
    pub state: WindowState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WindowState {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowFrame {
    pub size: [u32; 2],
    pub position: Option<WindowPosition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowPosition {
    // Native desktop origin, logical distance from that display's upper left.
    pub monitor: [i32; 2],
    pub offset: [i32; 2],
}

pub fn load_window(dir: Option<&Path>) -> WindowLayout {
    read(dir, "window")
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

pub fn save_window(dir: Option<&Path>, layout: WindowLayout) {
    if let Ok(json) = serde_json::to_string(&layout) {
        write(dir, "window", &json);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Palette {
    #[default]
    Toa,
    Graphite,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Accent {
    #[default]
    River,
    Coral,
    Emerald,
    Amber,
    Lavender,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppearanceSettings {
    pub palette: Palette,
    pub accent: Accent,
    pub animation_speed: i32,
}

pub fn load_appearance(dir: Option<&Path>) -> AppearanceSettings {
    let mut appearance = AppearanceSettings::default();
    for (key, value) in entries(&read(dir, "appearance").unwrap_or_default()) {
        match key {
            "animations" => {
                appearance.animation_speed = match value {
                    "fast" => 1,
                    "off" => 2,
                    _ => 0,
                };
            }
            "palette" => {
                appearance.palette = match value {
                    "graphite" => Palette::Graphite,
                    _ => Palette::Toa,
                };
            }
            "accent" => {
                appearance.accent = match value {
                    "coral" => Accent::Coral,
                    "emerald" => Accent::Emerald,
                    "amber" => Accent::Amber,
                    "lavender" => Accent::Lavender,
                    _ => Accent::River,
                };
            }
            _ => {}
        }
    }
    appearance
}

pub fn save_appearance(dir: Option<&Path>, appearance: AppearanceSettings) {
    let palette = match appearance.palette {
        Palette::Toa => "toa",
        Palette::Graphite => "graphite",
    };
    let accent = match appearance.accent {
        Accent::River => "river",
        Accent::Coral => "coral",
        Accent::Emerald => "emerald",
        Accent::Amber => "amber",
        Accent::Lavender => "lavender",
    };
    let animations = match appearance.animation_speed {
        1 => "fast",
        2 => "off",
        _ => "normal",
    };
    write(
        dir,
        "appearance",
        &format!("palette={palette}\naccent={accent}\nanimations={animations}\n"),
    );
}

pub const PODCAST_REFRESH_MINUTES: [u32; 5] = [0, 30, 60, 360, 1440];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodcastSettings {
    pub enabled: bool,
    pub download_dir: Option<PathBuf>,
    pub refresh_interval_minutes: u32,
}

impl Default for PodcastSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            download_dir: None,
            refresh_interval_minutes: 60,
        }
    }
}

impl PodcastSettings {
    pub fn default_download_dir() -> PathBuf {
        dirs::audio_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Podcasts")
    }

    pub fn resolved_download_dir(&self) -> PathBuf {
        self.download_dir
            .clone()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(Self::default_download_dir)
    }

    pub fn refresh_index(&self) -> i32 {
        PODCAST_REFRESH_MINUTES
            .iter()
            .position(|&m| m == self.refresh_interval_minutes)
            .unwrap_or(2) as i32
    }
}

pub fn podcast_refresh_from_index(index: i32) -> u32 {
    PODCAST_REFRESH_MINUTES
        .get(index.max(0) as usize)
        .copied()
        .unwrap_or(60)
}

pub fn load_podcasts(dir: Option<&Path>) -> PodcastSettings {
    let mut settings = PodcastSettings::default();
    for (key, value) in entries(&read(dir, "podcasts").unwrap_or_default()) {
        match key {
            "enabled" => settings.enabled = value != "false",
            "download_dir" => {
                settings.download_dir = (!value.is_empty()).then(|| PathBuf::from(value));
            }
            "refresh_interval_minutes" => {
                if let Ok(minutes) = value.parse::<u32>()
                    && PODCAST_REFRESH_MINUTES.contains(&minutes)
                {
                    settings.refresh_interval_minutes = minutes;
                }
            }
            _ => {}
        }
    }
    settings
}

pub fn save_podcasts(dir: Option<&Path>, settings: &PodcastSettings) {
    let download_dir = settings
        .download_dir
        .as_deref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let content = format!(
        "enabled={}\ndownload_dir={}\nrefresh_interval_minutes={}\n",
        settings.enabled, download_dir, settings.refresh_interval_minutes,
    );
    write(dir, "podcasts", &content);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_and_equalizer_round_trip_in_separate_files() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("toa");
        let dir = Some(config.as_path());
        let playback = PlaybackSettings {
            crossfade: 5,
            normalize_volume: true,
            resume_on_start: false,
            audio_output: Some("USB DAC = Auriculares".into()),
        };
        let eq = Equalizer {
            enabled: true,
            prevent_clipping: false,
            bands: [-12., 0., 1., 2., 3., 4., 5., 6., 7., 12.],
        };
        save_playback(dir, &playback);
        save_equalizer(dir, &eq);
        assert_eq!(load_playback(dir), playback);
        assert_eq!(load_equalizer(dir), eq);
    }

    #[test]
    fn partial_preferences_keep_defaults_and_clamp_audio_values() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Some(temp.path());
        fs::write(
            temp.path().join("playback"),
            "crossfade = 19\naudio_output=\n",
        )
        .unwrap();
        fs::write(temp.path().join("equalizer"), "bands=-20,bad,4,15\n").unwrap();
        assert_eq!(
            load_playback(dir),
            PlaybackSettings {
                crossfade: 12,
                ..PlaybackSettings::default()
            }
        );
        assert_eq!(
            load_equalizer(dir),
            Equalizer {
                bands: [-12., 0., 4., 12., 0., 0., 0., 0., 0., 0.],
                ..Equalizer::default()
            }
        );
    }

    #[test]
    fn general_preferences_keep_legacy_flags_and_shortcuts() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Some(temp.path());
        fs::write(
            temp.path().join("general"),
            "open_on_startup=true\nnotify_track_change=true\nauto_update=false\n",
        )
        .unwrap();
        let mut general = load_general(dir);
        assert!(general.mpris);
        general.mpris = false;
        assert!(!general.offline);
        general.offline = true;
        general.keep_playing_on_close = false;
        general.hide_from_dock = true;
        general.mini_player_on_top = false;
        general.use_xwayland = true;
        save_general(dir, &general).unwrap();
        save_media_keys(dir, false);
        assert_eq!(load_general(dir), general);
        assert!(general.open_on_startup && general.notify_track_change && !general.auto_update);
        assert!(!load_media_keys(dir));
    }

    #[test]
    fn changing_language_does_not_complete_onboarding() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Some(temp.path());
        assert_eq!(load_language(dir), Language::English);
        save_language(dir, Language::Spanish);
        assert_eq!(load_language(dir), Language::Spanish);
        assert_eq!(load_theme(dir), None);
        for theme in [Theme::System, Theme::Warm, Theme::Ink] {
            save_theme(dir, theme);
            assert_eq!(load_theme(dir), Some(theme));
        }
    }

    #[test]
    fn podcast_preferences_round_trip_and_validate_interval() {
        let temp = tempfile::tempdir().unwrap();
        let dir = Some(temp.path());
        assert_eq!(load_podcasts(dir), PodcastSettings::default());
        let custom = PodcastSettings {
            enabled: true,
            download_dir: Some(PathBuf::from("/tmp/toa-podcasts")),
            refresh_interval_minutes: 360,
        };
        save_podcasts(dir, &custom);
        assert_eq!(load_podcasts(dir), custom);
        assert_eq!(custom.refresh_index(), 3);
        assert_eq!(podcast_refresh_from_index(3), 360);

        fs::write(
            temp.path().join("podcasts"),
            "enabled=true\ndownload_dir=\nrefresh_interval_minutes=999\n",
        )
        .unwrap();
        let loaded = load_podcasts(dir);
        assert!(loaded.enabled);
        assert_eq!(loaded.download_dir, None);
        assert_eq!(loaded.refresh_interval_minutes, 60);
    }
}
