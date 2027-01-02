use super::*;

#[test]
fn backup_preview_can_be_dismissed_and_restored_from_welcome() {
    use super::super::{Backup, BackupStep, SettingsTab};

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.toa-backup");
    let mut player = test_player(dir.path());
    let folder = dir.path().join("Music");
    std::fs::create_dir(&folder).unwrap();
    player.request_scan(ScanRequest::Add(vec![folder.clone()]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    player.back_up_library(&path).unwrap();
    player.remove_folder(&folder).unwrap();
    let (controller, work, events) = test_controller(&ui, &player);
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    let backup = ui.global::<Backup>();
    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(0);
    ui.show().unwrap();
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    let receive = || controller.handle(events.recv_timeout(Duration::from_secs(5)).unwrap());
    let preview = || {
        backup.set_step(BackupStep::Checking);
        controller.submit(Job::PreviewRestore(path.clone()));
        receive();
        assert_eq!(backup.get_step(), BackupStep::Confirming);
        assert_eq!(backup.get_info().folders, 1);
    };
    preview();
    ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Escape.into(),
    });
    assert_eq!(backup.get_step(), BackupStep::Idle);
    assert_eq!(nav.get_onboarding_step(), 0);
    assert_eq!(ui.global::<Sources>().get_folders().row_count(), 0);
    preview();
    backup.invoke_confirm(true);
    receive();
    assert_eq!(backup.get_step(), BackupStep::Restored);
    assert_eq!(nav.get_onboarding_step(), -1);
    assert_eq!(nav.get_settings_tab(), SettingsTab::Sources);
    assert_eq!(ui.global::<Sources>().get_folders().row_count(), 1);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
}

#[test]
fn a_rescan_queued_after_removing_the_last_folder_finishes_without_a_job() {
    use super::super::Scan;
    use toa_core::ports::outbound::MusicStore;

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    let mut store = Database::open(std::path::Path::new(":memory:")).unwrap();
    store
        .update_library(
            std::slice::from_ref(&root),
            &[],
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
    let player = Player::load(
        RodioOutput::default(),
        LocalFiles(cached_tags(root.join("covers"))),
        store,
    )
    .unwrap();
    let (events, rx) = mpsc::channel();
    let sender = Sender {
        ui: ui.as_weak(),
        events,
    };
    let (jobs, work) = mpsc::channel();
    let handle = worker::start(player, work, sender, |_| {});
    jobs.send(Job::RemoveFolder(root)).unwrap();
    jobs.send(Job::Request(ScanRequest::Rescan)).unwrap();
    jobs.send(Job::Shutdown).unwrap();
    handle.join().unwrap();
    assert!(
        rx.try_iter()
            .any(|e| matches!(e, Event::Scan(Scan::Next(None))))
    );
}

#[test]
fn a_catalog_can_be_synced_by_id_with_no_local_folders() {
    use std::sync::Arc;
    use toa_core::{
        application::SourceRegistry,
        domain::{ProviderError, SourceId},
        ports::outbound::{CatalogProvider, CatalogSnapshot, LocalResolver},
    };

    struct Catalog;
    impl CatalogProvider for Catalog {
        fn name(&self) -> &str {
            "Home"
        }
        fn catalog(&self, _: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            panic!("Binding the desktop must not contact the provider")
        }
    }

    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let id = SourceId("server-1".into());
    let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().join("covers"))));
    sources
        .register_parts(id.clone(), Arc::new(Catalog), Arc::new(LocalResolver))
        .unwrap();
    let player = Player::load_with_sources(
        RodioOutput::default(),
        sources,
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (controller, work, rx) = test_controller(&ui, &player);
    let sources = ui.global::<Sources>();
    assert!(sources.get_can_rescan());
    let catalog = sources.get_catalogs().row_data(0).unwrap();
    assert_eq!(catalog.name, "Home");
    sources.invoke_sync_catalog(catalog.source.clone());
    assert!(
        matches!(work.try_recv(), Ok(Job::Request(ScanRequest::Sync(selected))) if selected == id)
    );
    let handle = worker::start(player, work, controller.sender.clone(), |_| {});
    sources.invoke_catalog_timeout(catalog.source.clone(), 30);
    sources.invoke_enable_catalog(catalog.source, false);
    controller.submit(Job::Shutdown);
    handle.join().unwrap();
    for event in rx.try_iter() {
        controller.handle(event);
    }
    assert!(!sources.get_can_rescan());
    let catalog = sources.get_catalogs().row_data(0).unwrap();
    assert!(!catalog.active);
    assert_eq!(catalog.timeout, 30);
}

#[test]
fn file_drops_submit_one_ordered_batch_and_only_open_after_setup() {
    let ui = test_window();
    let dir = tempfile::tempdir().unwrap();
    let player = test_player(dir.path());
    let (controller, work, _rx) = test_controller(&ui, &player);

    let nav = ui.global::<Nav>();
    nav.set_onboarding_step(0);
    controller.receive_drop(Vec::new());
    assert_eq!(nav.get_onboarding_step(), 0);
    assert!(work.try_recv().is_err());

    let paths = vec![
        dir.path().join("Río #1.flac"),
        dir.path().join("Voz.opus"),
        dir.path().join("Álbum"),
    ];
    controller.receive_drop(paths.clone());
    assert_eq!(nav.get_onboarding_step(), 2);
    assert!(matches!(work.try_recv(), Ok(Job::Request(ScanRequest::Add(batch))) if batch == paths));

    nav.set_onboarding_step(-1);
    controller.receive_drop(paths.clone());
    assert_eq!(nav.get_onboarding_step(), -1);
    assert!(
        matches!(work.try_recv(), Ok(Job::Request(ScanRequest::Open(batch))) if batch == paths)
    );
    assert!(work.try_recv().is_err());
}
