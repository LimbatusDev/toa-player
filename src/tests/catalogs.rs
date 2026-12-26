use super::*;

#[test]
fn stalled_catalog_times_out_without_holding_up_local_imports_or_accepting_late_results() {
    use std::sync::{Arc, Mutex};
    use toa_core::{
        application::{CatalogOptions, SourceRegistry},
        domain::{ProviderError, SourceId},
        ports::{
            inbound::ScanError,
            outbound::{CatalogProvider, CatalogSnapshot, LocalResolver},
        },
    };
    struct Stalled(Mutex<mpsc::Receiver<()>>);
    impl CatalogProvider for Stalled {
        fn name(&self) -> &str {
            "Slow"
        }
        fn catalog(&self, _: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            self.0
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| ProviderError::InvalidResponse)?;
            Ok(CatalogSnapshot::default())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let id = SourceId("slow".into());
    let (release, wait) = mpsc::channel();
    let mut registry = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
    registry
        .register_parts(
            id.clone(),
            Arc::new(Stalled(Mutex::new(wait))),
            Arc::new(LocalResolver),
        )
        .unwrap();
    let mut player = Player::load_with_sources(
        Output::default(),
        registry,
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    player
        .configure_catalog(
            &id,
            Some(CatalogOptions {
                name: "Slow".into(),
                enabled: true,
                timeout: Duration::from_secs(1),
            }),
        )
        .unwrap();
    player.request_scan(ScanRequest::Sync(id));
    fs::write(dir.path().join("song.wav"), []).unwrap();
    let add = || ScanRequest::Add(vec![dir.path().into()]);
    player.request_scan(add());
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    assert!(matches!(
        player.finish_scan(result),
        Err(ScanError::Provider(_, ProviderError::Unavailable))
    ));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    release.send(()).unwrap();
    assert_eq!(player.library().tracks.len(), 1);
    fs::remove_file(dir.path().join("song.wav")).unwrap();
    player.request_scan(ScanRequest::Rescan);
    let job = player.take_scan().unwrap();
    player.cancel_scans();
    player
        .finish_scan(job.run(|_, _, _| panic!("cancelled")))
        .unwrap();
    assert!(player.take_scan().is_none());
    assert_eq!(player.library().tracks.len(), 1);
}

#[test]
fn catalog_settings_disable_lookup_and_removal_invalidates_pending_results() {
    use toa_core::{
        application::{CatalogOptions, SourceRegistry},
        domain::{ProviderError, SourceId, Track},
        ports::outbound::{CatalogProvider, CatalogSnapshot, PlaybackResolver},
    };
    struct Server;
    impl CatalogProvider for Server {
        fn name(&self) -> &str {
            "Server"
        }
        fn catalog(&self, id: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            Ok(CatalogSnapshot {
                tracks: vec![Track::from_id(TrackId::Remote {
                    source: id.clone(),
                    item: "1".into(),
                })],
                complete: true,
            })
        }
    }
    impl PlaybackResolver for Server {
        fn resolve(&self, _: &TrackId) -> Result<std::path::PathBuf, PlaybackError> {
            Ok("cached".into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let id = SourceId("home".into());
    let load = || {
        let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().into())));
        sources.register(id.clone(), Server).unwrap();
        Player::load_with_sources(
            Output::default(),
            sources,
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player.request_scan(ScanRequest::Sync(id.clone()));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    let options = CatalogOptions {
        name: "Living room".into(),
        enabled: false,
        timeout: Duration::from_secs(45),
    };
    player
        .configure_catalog(&id, Some(options.clone()))
        .unwrap();
    // A build without this adapter should not list its saved tracks.
    // Loading it must leave the cache intact for a build with the adapter.
    let local_only = local_player(
        Output::default(),
        dir.path().into(),
        &dir.path().join("music.sqlite3"),
    );
    assert!(local_only.library().tracks.is_empty());
    drop(local_only);
    let mut player = load();
    assert_eq!(player.catalog_settings(), [(id.clone(), options.clone())]);
    player.request_scan(ScanRequest::Rescan);
    assert!(player.take_scan().is_none());
    let play = Command::PlayTracks {
        tracks: vec![player.library().tracks.shared(0)],
        start: 0,
    };
    assert!(matches!(
        player.execute(play),
        Err(PlaybackError::SourceUnavailable)
    ));
    player
        .configure_catalog(
            &id,
            Some(CatalogOptions {
                enabled: true,
                ..options.clone()
            }),
        )
        .unwrap();
    player.request_scan(ScanRequest::Sync(id.clone()));
    let late = player.take_scan().unwrap().run(|_, _, _| {});
    player.configure_catalog(&id, None).unwrap();
    player.finish_scan(late).unwrap();
    assert!(player.library().tracks.is_empty());
    assert!(load().catalogs().is_empty());
    assert!(load().library().tracks.is_empty());
    player
        .register_catalog(id.clone(), Server, options.clone())
        .unwrap();
    assert_eq!(load().catalog_settings(), [(id.clone(), options)]);
}

#[test]
fn independent_catalogs_reconcile_only_complete_listings_and_resolve_mixed_queues() {
    use std::{collections::VecDeque, path::PathBuf, sync::Mutex};
    use toa_core::{
        application::SourceRegistry,
        domain::{ProviderError, SourceId, Track},
        ports::{
            inbound::ScanError,
            outbound::{CatalogProvider, CatalogSnapshot, MusicStore, PlaybackResolver},
        },
    };

    struct Server(Mutex<VecDeque<CatalogSnapshot>>, std::thread::ThreadId);

    impl CatalogProvider for Server {
        fn name(&self) -> &str {
            "Music server"
        }

        fn catalog(&self, _: &SourceId) -> Result<CatalogSnapshot, ProviderError> {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .ok_or(ProviderError::Unavailable)
        }
    }
    impl PlaybackResolver for Server {
        fn prepare_catalog(
            &self,
            id: &SourceId,
            tracks: &[Track],
            context: &toa_core::ports::outbound::ScanContext,
        ) -> Result<(), ProviderError> {
            assert_ne!(std::thread::current().id(), self.1);
            assert!(tracks.len() <= 1);
            assert!(tracks.iter().all(|track| track.id.source() == Some(id)));
            assert!(context.remaining().is_some());
            Ok(())
        }

        fn resolve(&self, id: &TrackId) -> Result<PathBuf, PlaybackError> {
            Ok(Path::new("cache").join(&id.source().unwrap().0))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.sqlite3");
    let local = dir.path().join("local.flac");
    fs::write(&local, []).unwrap();
    let mut sources = SourceRegistry::new(LocalFiles(cached_tags(dir.path().join("art"))));
    let a = SourceId("home".into());
    let b = SourceId("work".into());
    let item = |source: &SourceId| {
        Track::from_id(TrackId::Remote {
            source: source.clone(),
            item: "42".into(),
        })
    };
    let full = |tracks| CatalogSnapshot {
        tracks,
        complete: true,
    };
    let server = |snapshots| Server(Mutex::new(snapshots), std::thread::current().id());
    sources
        .register(
            a.clone(),
            server(VecDeque::from([
                full(vec![item(&a), item(&a)]),
                CatalogSnapshot::default(),
                full(vec![item(&b)]),
                full(vec![]),
            ])),
        )
        .unwrap();
    sources
        .register(b.clone(), server(VecDeque::from([full(vec![item(&b)])])))
        .unwrap();
    assert_eq!(
        sources.register(b.clone(), server(VecDeque::new())),
        Err(ProviderError::DuplicateSource)
    );
    assert_eq!(
        sources.resolve(&item(&b).id).unwrap(),
        Path::new("cache/work")
    );
    let mut player =
        Player::load_with_sources(Output::default(), sources, Database::open(&db).unwrap())
            .unwrap();
    player.request_scan(ScanRequest::Add(vec![local.clone()]));
    assert_eq!(
        player.catalogs(),
        [
            (a.clone(), "Music server".to_owned()),
            (b.clone(), "Music server".to_owned())
        ]
    );
    player.request_scan(ScanRequest::Rescan);
    while let Some(job) = player.take_scan() {
        assert!(player.take_scan().is_none());
        player.finish_scan(job.run(|_, _, _| {})).unwrap();
    }
    assert_eq!(player.library().tracks.len(), 3);
    let tracks = vec![Track::from_path(local), item(&a), item(&b)];
    player
        .execute(Command::PlayTracks {
            tracks: tracks.into_iter().map(Into::into).collect(),
            start: 0,
        })
        .unwrap();
    player.execute(Command::Next).unwrap();
    assert_eq!(player.status().track.unwrap().id, item(&a).id);
    player.set_favorites(vec![item(&a).id], true).unwrap();
    player.execute(Command::Next).unwrap();
    assert_eq!(player.status().track.unwrap().id, item(&b).id);
    player.shutdown().unwrap();
    let mut sync_a = || {
        player.request_scan(ScanRequest::Sync(a.clone()));
        let job = player.take_scan().unwrap();
        let result = player.finish_scan(job.run(|_, _, _| {}));
        (result, player.library().tracks.len())
    };
    assert!(matches!(sync_a(), (Ok(()), 3)));
    assert!(matches!(
        sync_a(),
        (
            Err(ScanError::Provider(_, ProviderError::InvalidResponse)),
            3
        )
    ));
    assert!(matches!(sync_a(), (Ok(()), 2)));
    assert!(matches!(
        sync_a(),
        (Err(ScanError::Provider(_, ProviderError::Unavailable)), 2)
    ));
    let (library, session) = Database::open(&db).unwrap().load().unwrap();
    assert!(library.tracks.iter().any(|t| t.id == item(&b).id));
    assert!(library.favorites.contains_key(&item(&a).id));
    assert!(!library.favorites.contains_key(&item(&b).id));
    assert_eq!(session.tracks[1].id, item(&a).id);
    assert_eq!(session.tracks[2].id, item(&b).id);
}
