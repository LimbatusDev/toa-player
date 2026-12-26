use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::{Desktop, LinkInfo, LinkStatus, Settings, show_error};
use crate::integrations::{Action, Controls, Descriptor, ServiceId, State};

impl From<&Descriptor> for LinkInfo {
    fn from(service: &Descriptor) -> Self {
        Self {
            service: service.id.into(),
            title: service.title.into(),
            description: service.description.into(),
            key_label: service.key_label.unwrap_or_default().into(),
            secret_label: service.secret_label.unwrap_or_default().into(),
            setup_label: service.setup_label.into(),
            status: LinkStatus::Connecting,
            ..Default::default()
        }
    }
}

fn update(settings: &Settings, id: ServiceId, state: State) {
    let rows = settings.get_integrations();
    let Some((index, mut info)) = rows.iter().enumerate().find(|(_, row)| row.service == id) else {
        return;
    };
    info.username = Default::default();
    info.waiting_message = Default::default();
    info.status = match state {
        State::Off => LinkStatus::Off,
        State::Connecting => LinkStatus::Connecting,
        State::Authorize => LinkStatus::Authorize,
        State::Connected(name) => {
            info.username = name.into();
            LinkStatus::Connected
        }
        State::Retrying => LinkStatus::Retrying,
        State::Waiting(message) => {
            info.waiting_message = message.into();
            LinkStatus::Waiting
        }
        State::Invalid => LinkStatus::Invalid,
        State::Unavailable => LinkStatus::Unavailable,
        State::Locked => LinkStatus::Locked,
        State::StorageError => LinkStatus::StorageError,
        State::SharingPaused => LinkStatus::SharingPaused,
        State::DisconnectFailed => LinkStatus::DisconnectFailed,
        State::Revoked => LinkStatus::Revoked,
    };
    rows.set_row_data(index, info);
}

impl Desktop {
    pub fn integration_updates(&self) -> impl Fn(ServiceId, State) + Send + Clone + 'static {
        let weak = self.ui.as_weak();
        move |id, state| {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                update(&ui.global::<Settings>(), id, state);
            });
        }
    }

    pub fn bind_integrations(&self, controls: impl Controls) {
        bind(&self.ui.global::<Settings>(), controls);
    }
}

fn bind(settings: &Settings, controls: impl Controls) {
    let network = controls.clone();
    settings.on_offline_changed(move |offline| {
        crate::network::set_offline(offline);
        network.network_changed();
    });
    let rows = VecModel::from_iter(controls.services().map(LinkInfo::from));
    settings.set_integrations(ModelRc::new(rows));
    let connect = controls.clone();
    settings.on_connect(move |id, key, secret| {
        connect.send(
            id.as_str(),
            Action::Connect {
                key: key.trim().to_owned(),
                secret: secret.trim().to_owned(),
            },
        );
    });
    let confirm = controls.clone();
    settings.on_confirm(move |id| confirm.send(id.as_str(), Action::Confirm));
    let disconnect = controls.clone();
    settings.on_disconnect(move |id| disconnect.send(id.as_str(), Action::Disconnect));
    settings.on_service_page(move |id| {
        if let Some(service) = controls.services().find(|s| s.id == id.as_str())
            && let Err(error) = crate::network::open(service.setup_url)
        {
            show_error(error.to_string());
        }
    });
}

#[test]
fn custom_services_route_actions_and_updates_by_id_and_keep_live_translations() {
    use std::sync::mpsc;

    const EXAMPLE: Descriptor = Descriptor {
        id: "example",
        title: "Example",
        description: "listen-history",
        key_label: None,
        secret_label: Some("user-token"),
        setup_label: "get-token",
        setup_url: "https://example.org",
    };
    const SERVICES: &[Descriptor] = &[
        Descriptor {
            id: "other",
            ..EXAMPLE
        },
        EXAMPLE,
    ];
    #[derive(Clone)]
    struct TestControls(mpsc::Sender<(String, Action)>);
    impl Controls for TestControls {
        fn services(&self) -> impl Iterator<Item = &'static Descriptor> {
            SERVICES.iter()
        }

        fn send(&self, id: &str, action: Action) {
            self.0.send((id.to_owned(), action)).unwrap();
        }

        fn network_changed(&self) {}
    }

    let ui = super::tests::test_window();
    let settings = ui.global::<Settings>();
    let (tx, rx) = mpsc::channel();
    bind(&settings, TestControls(tx));
    update(&settings, "other", State::Off);
    update(&settings, "example", State::Authorize);
    update(&settings, "unknown", State::Locked);
    let rows = settings.get_integrations();
    assert_eq!(rows.row_data(0).unwrap().status, LinkStatus::Off);
    let row = rows.row_data(1).unwrap();
    assert_eq!(row.status, LinkStatus::Authorize);
    assert_eq!(row.title, "Example");
    assert!(row.key_label.is_empty());
    assert_eq!(row.secret_label, "user-token");
    settings.invoke_confirm(row.service.clone());
    let (id, action) = rx.try_recv().unwrap();
    assert_eq!(id, "example");
    assert!(matches!(action, Action::Confirm));
    update(&settings, "example", State::Connected("listener".into()));
    assert_eq!(rows.row_data(1).unwrap().username, "listener");
    update(&settings, "example", State::Off);
    assert!(rows.row_data(1).unwrap().username.is_empty());
    slint::select_bundled_translation("es").unwrap();
    assert_eq!(
        settings.invoke_integration_text(row.setup_label.clone()),
        "Obtener token"
    );
    slint::select_bundled_translation("en").unwrap();
    assert_eq!(
        settings.invoke_integration_text(row.setup_label),
        "Get token"
    );
}
