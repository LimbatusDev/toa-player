use slint::ComponentHandle;

use super::{Desktop, Integration, LinkInfo, LinkStatus, Settings, show_error};
use crate::integrations::{Action as LinkAction, Controls, Service, State};

impl From<Integration> for Service {
    fn from(value: Integration) -> Self {
        match value {
            Integration::LastFm => Self::LastFm,
            Integration::ListenBrainz => Self::ListenBrainz,
            Integration::Discord => Self::Discord,
        }
    }
}

impl From<State> for LinkInfo {
    fn from(state: State) -> Self {
        let mut info = Self::default();
        info.status = match state {
            State::Off => LinkStatus::Off,
            State::Connecting => LinkStatus::Connecting,
            State::Authorize => LinkStatus::Authorize,
            State::Connected(name) => {
                info.username = name.into();
                LinkStatus::Connected
            }
            State::Retrying => LinkStatus::Retrying,
            State::WaitingForDiscord => LinkStatus::Waiting,
            State::Invalid => LinkStatus::Invalid,
            State::Unavailable => LinkStatus::Unavailable,
            State::Locked => LinkStatus::Locked,
            State::StorageError => LinkStatus::StorageError,
            State::Revoked => LinkStatus::Revoked,
        };
        info
    }
}

impl Desktop {
    pub fn integration_updates(&self) -> impl Fn(Service, State) + Send + Clone + 'static {
        let weak = self.ui.as_weak();
        move |service, state| {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let settings = ui.global::<Settings>();
                match service {
                    Service::LastFm => settings.set_last_fm(state.into()),
                    Service::ListenBrainz => settings.set_listen_brainz(state.into()),
                    Service::Discord => settings.set_discord(state.into()),
                }
            });
        }
    }

    pub fn bind_integrations(&self, controls: impl Controls) {
        let settings = self.ui.global::<Settings>();
        let connect = controls.clone();
        settings.on_connect(move |service, key, secret| {
            connect.send(
                service.into(),
                LinkAction::Connect {
                    key: key.trim().to_owned(),
                    secret: secret.trim().to_owned(),
                },
            );
        });
        let confirm = controls.clone();
        settings.on_confirm_last_fm(move || confirm.send(Service::LastFm, LinkAction::Confirm));
        settings.on_disconnect(move |service| controls.send(service.into(), LinkAction::Disconnect));
        settings.on_service_page(|service| {
            let url = match service {
                Integration::LastFm => "https://www.last.fm/api/accounts",
                Integration::ListenBrainz => "https://listenbrainz.org/settings/",
                Integration::Discord => "https://discord.com/developers/applications",
            };
            if let Err(error) = webbrowser::open(url) {
                show_error(error.to_string());
            }
        });
    }
}
