use std::path::PathBuf;

use slint::ComponentHandle;

use super::{
    AccentColor, AppWindow, MotionSettings, Music, Nav, Theme as UiTheme, ThemeMode, ThemePalette,
};
use crate::preferences::{Accent, Palette, Theme};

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

impl From<Palette> for ThemePalette {
    fn from(palette: Palette) -> Self {
        match palette {
            Palette::Toa => Self::Toa,
            Palette::Graphite => Self::Graphite,
        }
    }
}

impl From<ThemePalette> for Palette {
    fn from(palette: ThemePalette) -> Self {
        match palette {
            ThemePalette::Toa => Self::Toa,
            ThemePalette::Graphite => Self::Graphite,
        }
    }
}

impl From<Accent> for AccentColor {
    fn from(accent: Accent) -> Self {
        match accent {
            Accent::River => Self::River,
            Accent::Coral => Self::Coral,
            Accent::Emerald => Self::Emerald,
            Accent::Amber => Self::Amber,
            Accent::Lavender => Self::Lavender,
        }
    }
}

impl From<AccentColor> for Accent {
    fn from(accent: AccentColor) -> Self {
        match accent {
            AccentColor::River => Self::River,
            AccentColor::Coral => Self::Coral,
            AccentColor::Emerald => Self::Emerald,
            AccentColor::Amber => Self::Amber,
            AccentColor::Lavender => Self::Lavender,
        }
    }
}

// Slint 1.19 applies the Windows preference to every `animate`.
#[cfg(target_os = "macos")]
pub(super) fn system_motion(ui: &AppWindow) {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    ui.global::<MotionSettings>()
        .set_reduced(workspace.accessibilityDisplayShouldReduceMotion());
}

#[cfg(target_os = "linux")]
pub(super) fn system_motion(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        use std::process::Command;
        let kde = std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|s| s.split(':').any(|part| part.eq_ignore_ascii_case("kde")));
        let result = if kde {
            Command::new("kreadconfig6")
                .args([
                    "--file",
                    "kdeglobals",
                    "--group",
                    "KDE",
                    "--key",
                    "AnimationDurationFactor",
                ])
                .output()
        } else {
            Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", "enable-animations"])
                .output()
        };
        if let Ok(output) = result
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let reduced = if kde {
                text.trim().parse::<f32>() == Ok(0.)
            } else {
                text.trim() == "false"
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.global::<MotionSettings>().set_reduced(reduced)
            });
        }
    });
}

pub(super) fn setup(ui: &AppWindow, config: PathBuf) {
    use crate::preferences::{
        AppearanceSettings, load_appearance, load_theme, save_appearance, save_theme,
    };
    let theme = ui.global::<UiTheme>();
    if let Some(saved) = load_theme(Some(&config)) {
        theme.set_mode(saved.into());
        ui.global::<Nav>().set_onboarding_step(-1);
    }
    let appearance = load_appearance(Some(&config));
    theme.set_palette(appearance.palette.into());
    theme.set_accent_color(appearance.accent.into());
    ui.global::<MotionSettings>()
        .set_speed(appearance.animation_speed);

    let weak = ui.as_weak();
    let welcome_config = config.clone();
    ui.global::<Music>().on_welcome_finished(move || {
        save_theme(
            Some(&welcome_config),
            weak.unwrap().global::<UiTheme>().get_mode().into(),
        );
    });
    let weak = ui.as_weak();
    let mode_config = config.clone();
    theme.on_mode_changed(move |mode| {
        if weak.unwrap().global::<Nav>().get_onboarding_step() < 0 {
            save_theme(Some(&mode_config), mode.into());
        }
    });
    let weak = ui.as_weak();
    theme.on_appearance_changed(move || {
        let ui = weak.unwrap();
        let theme = ui.global::<UiTheme>();
        save_appearance(
            Some(&config),
            AppearanceSettings {
                palette: theme.get_palette().into(),
                accent: theme.get_accent_color().into(),
                animation_speed: ui.global::<MotionSettings>().get_speed(),
            },
        );
    });
}

#[test]
fn reduced_motion_overrides_speed_without_replacing_the_preference() {
    let dir = tempfile::tempdir().unwrap();
    let ui = super::tests::test_window();
    setup(&ui, dir.path().to_owned());
    let motion = ui.global::<MotionSettings>();
    let theme = ui.global::<UiTheme>();
    assert_eq!(motion.get_factor(), 1.);
    motion.set_speed(1);
    assert_eq!(motion.get_factor(), 0.5);
    motion.set_reduced(true);
    assert_eq!(motion.get_factor(), 0.);
    theme.set_palette(ThemePalette::Graphite);
    theme.invoke_appearance_changed();
    let restored = AppWindow::new().unwrap();
    setup(&restored, dir.path().to_owned());
    assert_eq!(
        restored.global::<UiTheme>().get_palette(),
        ThemePalette::Graphite
    );
    let motion = restored.global::<MotionSettings>();
    assert_eq!(motion.get_speed(), 1);
    motion.set_speed(2);
    assert_eq!(motion.get_factor(), 0.);
}
