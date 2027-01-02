use super::*;

#[test]
fn offline_mode_blocks_network_actions_but_keeps_local_episode_playback() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, jobs, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    ui.global::<Settings>().set_offline(true);
    subscribe(&controller, &events, "A");
    state.invoke_search_itunes("test".into());
    state.invoke_subscribe_feed("https://localhost/feed.xml".into(), "".into(), false);
    state.invoke_refresh_all();
    state.invoke_download_episode(0);
    assert!(!state.get_searching() && !state.get_subscribing() && !state.get_refreshing());
    assert!(!state.get_episodes().row_data(0).unwrap().downloading);
    downloaded_episode(&controller, &events, 0, &dir.path().join("download.mp3"));
    state.invoke_play_episode(0);
    assert!(matches!(
        jobs.try_recv(),
        Ok(Job::Execute(
            toa_core::ports::inbound::Command::PlayAt { .. }
        ))
    ));
}

#[test]
fn a_late_download_cannot_attach_to_a_new_subscription() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    let path = dir.path().join("old.mp3");
    std::fs::write(&path, []).unwrap();
    let request = controller.podcasts.borrow_mut().begin_download(0).unwrap();
    state.invoke_unsubscribe_selected();
    stored(&controller, &events);
    subscribe(&controller, &events, "A");
    let new_request = controller.podcasts.borrow_mut().begin_download(0).unwrap();
    controller.handle_podcast_event(PodcastEvent::DownloadProgress {
        request: new_request,
        progress: 0.5,
    });
    controller.handle_podcast_event(PodcastEvent::EpisodeDownloaded {
        request,
        result: Ok(path),
    });
    state.invoke_select_podcast(0);
    stored(&controller, &events);
    assert!(!state.get_episodes().row_data(0).unwrap().downloaded);
    assert_eq!(
        state.get_episodes().row_data(0).unwrap().download_progress,
        0.5
    );
}

#[test]
fn a_refresh_invalidates_the_menu_before_another_download_takes_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    let mut initial = feed("A");
    let FeedFetch::Updated { feed: show, .. } = &mut initial else {
        unreachable!()
    };
    let mut newer = show.episodes[0].clone();
    newer.guid = "2".into();
    newer.title = "Newer".into();
    newer.published_ts += 1;
    show.episodes.push(newer);
    controller.handle_podcast_event(PodcastEvent::Subscribed {
        feed_url: "A".into(),
        result: Ok(initial),
        cover_path: None,
        private: false,
    });
    stored(&controller, &events);
    stored(&controller, &events);
    let path = dir.path().join("newer.mp3");
    downloaded_episode(&controller, &events, 0, &path);
    let older = dir.path().join("older.mp3");
    downloaded_episode(&controller, &events, 1, &older);

    state.invoke_refresh_selected();
    state.invoke_open_episode_details(1);
    state.set_episode_menu_index(1);
    let mut update = feed("A");
    let FeedFetch::Updated { feed: show, .. } = &mut update else {
        unreachable!()
    };
    show.episodes[0].published_ts += 2;
    controller.handle_podcast_event(PodcastEvent::Refreshed {
        updates: vec![("A".into(), Ok(update), None)],
        silent: true,
    });
    stored(&controller, &events);
    stored(&controller, &events);
    assert_eq!(state.get_detail_episode_index(), 0);
    assert_eq!(state.get_episodes().row_data(1).unwrap().title, "Newer");
    state.invoke_delete_episode_file(state.invoke_take_episode_menu_index());
    assert!(path.exists() && older.exists());

    state.set_episode_menu_index(0);
    state.invoke_delete_episode_file(state.invoke_take_episode_menu_index());
    stored(&controller, &events);
    assert!(path.exists() && !older.exists());
}

#[test]
fn a_temporarily_unavailable_download_reappears_when_the_drive_returns() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    let path = dir.path().join("one.mp3");
    downloaded_episode(&controller, &events, 0, &path);
    std::fs::remove_file(&path).unwrap();
    state.invoke_select_podcast(0);
    stored(&controller, &events);
    assert!(!state.get_episodes().row_data(0).unwrap().downloaded);
    std::fs::write(&path, []).unwrap();
    state.invoke_select_podcast(0);
    stored(&controller, &events);
    assert!(state.get_episodes().row_data(0).unwrap().downloaded);
}
