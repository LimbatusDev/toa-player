use super::*;
use super::super::{LinkInfo, LinkStatus, Settings, SettingsTab, Theme, ThemeMode};

#[test]
fn integration_preview() {
    let ui = test_window();
    let nav = ui.global::<Nav>();
    let settings = ui.global::<Settings>();
    let theme = ui.global::<Theme>();
    theme.set_mode(ThemeMode::Ink);
    slint::select_bundled_translation("en").unwrap();
    nav.set_onboarding_step(4);
    let services = [
        LinkInfo {
            service:"lastfm".into(),title:"Last.fm".into(),status:LinkStatus::Off,
            description:"scrobble-profile".into(), key_label:"api-key".into(),
            secret_label:"shared-secret".into(),setup_label:"get-api-key".into(),..Default::default()
        },
        LinkInfo {
            service:"listenbrainz".into(),title:"ListenBrainz".into(),status:LinkStatus::Off,
            description:"listen-history".into(), secret_label:"user-token".into(),
            setup_label:"get-token".into(),..Default::default()
        },
        LinkInfo {
            service:"discord".into(),title:"Discord Rich Presence".into(),status:LinkStatus::Waiting,
            description:"rich-presence".into(), key_label:"application-id".into(),
            setup_label:"developer-portal".into(),waiting_message:"waiting-for-app".into(),..Default::default()
        },
    ];
    settings.set_integrations(services.clone().into());
    ui.show().unwrap();
    let window = ui.window();
    window.set_size(slint::LogicalSize::new(1280.,820.));
    window.dispatch_event(WindowEvent::WindowActiveChanged(true));
    let save = |name:&str| {
        window.take_snapshot().unwrap();
        mock_elapsed_time(Duration::from_millis(800));
        slint::platform::update_timers_and_animations();
        let image = window.take_snapshot().unwrap();
        image::save_buffer(format!("/private/var/folders/sj/txzmkgpd46l8m9z9dtg6pkd80000gn/T/opencode/toa-{name}.png"),image.as_bytes(),image.width(),image.height(),image::ColorType::Rgba8).unwrap();
    };
    save("default");
    for op in std::env::var("TOA_PREVIEW").unwrap_or_else(|_|"es small warm settings offline".into()).split_whitespace() {
        match op {
            "es"|"en"=> slint::select_bundled_translation(op).unwrap(),
            "small"=> window.set_size(slint::LogicalSize::new(960.,640.)),
            "large"=> window.set_size(slint::LogicalSize::new(1440.,900.)),
            "warm"=> theme.set_mode(ThemeMode::Warm),
            "settings"=> { nav.set_onboarding_step(-1);nav.invoke_go(Screen::Settings);nav.set_settings_tab(SettingsTab::Integrations); },
            "offline"=>settings.set_offline(true),
            "states"=> {
                let mut rows=services.clone();
                rows[0].status=LinkStatus::Authorize;
                rows[1].status=LinkStatus::Connected;
                rows[1].username="listener".into();
                rows[2].status=LinkStatus::DisconnectFailed;
                settings.set_integrations(rows.into());
            },
            "off"=> {
                let mut rows=services.clone();
                rows[2].status=LinkStatus::Off;
                settings.set_integrations(rows.into());
            },
            _=> {
                let (x,y)=op.split_once(',').unwrap();
                let position=slint::LogicalPosition::new(x.parse().unwrap(),y.parse().unwrap());
                let button=slint::platform::PointerEventButton::Left;
                window.dispatch_event(WindowEvent::PointerMoved {position});
                window.dispatch_event(WindowEvent::PointerPressed {position,button});
                window.dispatch_event(WindowEvent::PointerReleased {position,button});
            }
        }
        save(op);
    }
}
