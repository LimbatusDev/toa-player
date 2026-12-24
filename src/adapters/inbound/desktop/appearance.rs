use std::path::PathBuf;

use slint::ComponentHandle;

use super::{AccentColor, AppWindow, Music, Nav, Theme as UiTheme, ThemeMode, ThemePalette};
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
    let palette_config = config.clone();
    theme.on_palette_changed(move |palette| {
        let accent = weak.unwrap().global::<UiTheme>().get_accent_color().into();
        save_appearance(
            Some(&palette_config),
            AppearanceSettings {
                palette: palette.into(),
                accent,
            },
        );
    });
    let weak = ui.as_weak();
    theme.on_accent_changed(move |accent| {
        let palette = weak.unwrap().global::<UiTheme>().get_palette().into();
        save_appearance(
            Some(&config),
            AppearanceSettings {
                palette,
                accent: accent.into(),
            },
        );
    });
}
