use super::super::{PodcastState, podcasts::PodcastEvent};
use super::*;
use crate::adapters::outbound::podcasts::{FeedFetch, rss};

fn feed(title: &str) -> FeedFetch {
    let xml = format!(
        r#"<rss xmlns:itunes="urn:itunes:podcast"><channel><title>{title}</title><item>
        <guid>1</guid><title>Épisode {title}</title><itunes:duration>120</itunes:duration>
        <enclosure url="https://example.org/one.mp3"/>
        </item></channel></rss>"#
    );
    FeedFetch::Updated {
        feed: rss::parse(&xml).unwrap(),
        etag: None,
        last_modified: None,
    }
}

fn next_stored(events: &mpsc::Receiver<Event>) -> Event {
    loop {
        let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
        if matches!(event, Event::Podcast(PodcastEvent::Stored(_))) {
            return event;
        }
    }
}

fn stored(controller: &Controller, events: &mpsc::Receiver<Event>) {
    controller.handle(next_stored(events));
}

fn subscribe(controller: &Controller, events: &mpsc::Receiver<Event>, name: &str) {
    controller.handle_podcast_event(PodcastEvent::Subscribed {
        feed_url: name.into(),
        result: Ok(feed(name)),
        cover_path: None,
        private: false,
    });
    stored(controller, events);
    stored(controller, events);
}

#[test]
#[ignore = "manual timing of podcast UI updates with 1,000 episodes in SQLite"]
fn podcast_timings() {
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    let mut result = feed("A");
    let FeedFetch::Updated { feed, .. } = &mut result else {
        unreachable!()
    };
    let mut sample = feed.episodes.pop().unwrap();
    sample.description = "a".repeat(1024);
    feed.episodes = (1..=1000)
        .map(|i| {
            let mut episode = sample.clone();
            episode.guid = i.to_string();
            episode.title = format!("Episode {i}");
            episode.published_ts = i;
            episode
        })
        .collect();
    let start = Instant::now();
    controller.handle_podcast_event(PodcastEvent::Subscribed {
        feed_url: "A".into(),
        result: Ok(result),
        cover_path: None,
        private: false,
    });
    let dispatch = start.elapsed();
    stored(&controller, &events);
    let event = events.recv_timeout(Duration::from_secs(10)).unwrap();
    let render = Instant::now();
    controller.handle(event);
    let publish = render.elapsed();
    let subscribe = start.elapsed();
    assert_eq!(state.get_episodes().row_count(), 1000);
    let mut times = Vec::new();
    for _ in 0..7 {
        let start = Instant::now();
        state.invoke_select_podcast(0);
        stored(&controller, &events);
        times.push(start.elapsed());
        assert_eq!(state.get_episodes().row_count(), 1000);
        assert!(state.get_status_message().is_empty());
    }
    times.sort();
    eprintln!(
        "1k episodes: dispatch {dispatch:?}, publish {publish:?}, total {subscribe:?}, reselect median {:?}",
        times[3]
    );
}

#[test]
fn offline_mode_blocks_network_actions_but_keeps_local_episode_playback() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, jobs, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    ui.global::<super::super::Settings>().set_offline(true);
    subscribe(&controller, &events, "A");
    state.invoke_search_itunes("test".into());
    state.invoke_subscribe_feed("https://localhost/feed.xml".into(), "".into(), false);
    state.invoke_refresh_all();
    state.invoke_download_episode(0);
    assert!(!state.get_searching() && !state.get_subscribing() && !state.get_refreshing());
    assert!(!state.get_episodes().row_data(0).unwrap().downloading);
    let request = controller.podcasts.borrow_mut().begin_download(0).unwrap();
    let path = dir.path().join("download.mp3");
    std::fs::write(&path, []).unwrap();
    controller.handle_podcast_event(PodcastEvent::EpisodeDownloaded {
        request,
        result: Ok(path),
    });
    stored(&controller, &events);
    state.invoke_play_episode(0);
    assert!(matches!(
        jobs.try_recv(),
        Ok(Job::Execute(
            toa_core::ports::inbound::Command::PlayAt { .. }
        ))
    ));
}

#[test]
fn late_refresh_does_not_restore_an_unsubscribed_show_or_change_selection() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    assert!(!state.get_has_podcast());
    subscribe(&controller, &events, "A");
    subscribe(&controller, &events, "B");
    assert_eq!(state.get_current_podcast().title, "B");
    state.invoke_refresh_selected();
    state.invoke_unsubscribe_selected();
    controller.handle_podcast_event(PodcastEvent::Refreshed {
        updates: vec![("B".into(), Ok(feed("B")), None)],
        silent: false,
    });
    stored(&controller, &events);
    stored(&controller, &events);
    stored(&controller, &events);
    assert_eq!(state.get_podcasts().row_count(), 1);
    assert_eq!(state.get_selected_index(), 0);
    assert_eq!(state.get_current_podcast().title, "A");
}

#[test]
fn a_late_selection_cannot_replace_a_newer_request() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    for name in ["A", "B", "C"] {
        subscribe(&controller, &events, name);
    }
    state.invoke_select_podcast(0);
    let late = events.recv_timeout(Duration::from_secs(5)).unwrap();
    state.invoke_select_podcast(1);
    controller.handle(late);
    assert!(state.get_loading());
    assert_eq!(state.get_current_podcast().title, "C");
    stored(&controller, &events);
    assert!(!state.get_loading());
    assert_eq!(state.get_current_podcast().title, "B");
    assert_eq!(state.get_episodes().row_data(0).unwrap().title, "Épisode B");
}

#[test]
fn closing_with_pending_writes_persists_toggles_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let ui = test_window();
    let (controller, _, events) = test_controller_at(&ui, &test_player(dir.path()), &path);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    state.invoke_mark_all_played();
    state.invoke_toggle_episode_played(0);
    state.invoke_toggle_episode_played(0);
    drop(controller);
    drop(ui);
    let db = crate::adapters::outbound::podcasts::PodcastStore::open(&path).unwrap();
    assert!(db.list_episodes("A").unwrap()[0].played);
}

#[test]
fn a_failed_episode_read_keeps_the_previous_selection_visible() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let path = dir.path().join("podcasts.sqlite3");
    let (controller, _, events) = test_controller_at(&ui, &test_player(dir.path()), &path);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "B");
    subscribe(&controller, &events, "A");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE podcast_episodes SET title = X'FF' WHERE title = 'Épisode B'",
            [],
        )
        .unwrap();
    state.invoke_select_podcast(1);
    state.set_podcast_menu_open(true);
    stored(&controller, &events);
    assert!(!state.get_podcast_menu_open());
    assert_eq!(state.get_selected_index(), 0);
    assert_eq!(state.get_episodes().row_count(), 1);
    assert!(!state.get_status_message().is_empty());
}

#[test]
fn episode_search_ignores_accents_and_case() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    state.invoke_filter_episodes("EPISODE A".into());
    assert_eq!(state.get_episodes().row_count(), 1);
    subscribe(&controller, &events, "B");
    state.invoke_filter_episodes("EPISODE A".into());
    assert_eq!(state.get_episodes().row_count(), 0);
    state.invoke_filter_episodes("EPISODE B".into());
    assert_eq!(state.get_episodes().row_count(), 1);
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

fn downloaded_episode(
    controller: &Controller,
    events: &mpsc::Receiver<Event>,
    row: i32,
    path: &std::path::Path,
) {
    std::fs::write(path, []).unwrap();
    let request = controller
        .podcasts
        .borrow_mut()
        .begin_download(row)
        .unwrap();
    controller.handle_podcast_event(PodcastEvent::EpisodeDownloaded {
        request,
        result: Ok(path.to_owned()),
    });
    stored(controller, events);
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

#[test]
fn a_tagged_episode_stays_private_across_scans_and_session_restore() {
    use toa_core::ports::inbound::Command;
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("Music");
    let episodes = music.join("Podcasts");
    std::fs::create_dir_all(&episodes).unwrap();
    let load = || {
        Player::load(
            crate::tests::Output::default(),
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    player.request_scan(ScanRequest::Add(vec![music]));
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();

    let ui = test_window();
    let (controller, work, events) = test_controller(&ui, &player);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    let path = episodes.join("episode.opus");
    downloaded_episode(&controller, &events, 0, &path);
    std::fs::write(
        &path,
        include_bytes!("../../../../tests/fixtures/tone.opus"),
    )
    .unwrap();
    state.invoke_play_episode(0);
    let Job::Execute(play) = work.try_recv().unwrap() else {
        panic!("missing play command")
    };
    player.execute(play).unwrap();
    let play_id = player.status().play_id;
    assert!(player.status().track.unwrap().shareable_tags().is_none());

    player.request_scan(ScanRequest::Refresh);
    let result = player.take_scan().unwrap().run(|_, _, _| {});
    player.finish_scan(result).unwrap();
    assert_eq!(player.status().play_id, play_id);
    let song = player.library().tracks.shared(0);
    assert_eq!(song.id, player.queue()[0].id);
    assert!(song.shareable_tags().is_some());
    assert!(player.status().track.unwrap().shareable_tags().is_none());

    player.save_session().unwrap();
    player.execute(Command::AppendQueue(vec![song])).unwrap();
    state.invoke_enqueue_episode(0, false);
    let Job::Execute(enqueue) = work.try_recv().unwrap() else {
        panic!("missing enqueue command")
    };
    player.execute(enqueue).unwrap();
    player.shutdown().unwrap();
    drop(player);

    let mut restored = load();
    restored.execute(Command::Play).unwrap();
    assert!(restored.status().track.unwrap().shareable_tags().is_none());
    // The upcoming entries have the same file ID but different privacy rules.
    assert!(restored.status().upcoming[0].shareable_tags().is_some());
    assert!(restored.status().upcoming[1].shareable_tags().is_none());
    restored
        .execute(Command::EditUpcoming {
            from: 1,
            to: Some(0),
        })
        .unwrap();
    restored.shutdown().unwrap();
    drop(restored);

    let mut restored = load();
    restored.execute(Command::Next).unwrap();
    assert!(restored.status().track.unwrap().shareable_tags().is_none());
    restored.execute(Command::Next).unwrap();
    assert!(restored.status().track.unwrap().shareable_tags().is_some());
}

#[test]
fn playing_a_download_as_music_keeps_the_episode_checkpoint() {
    use toa_core::{domain::Track, ports::inbound::Command};

    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = Player::load(
        crate::tests::Output::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (controller, jobs, events) = test_controller(&ui, &player);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    let path = dir.path().join("one.mp3");
    downloaded_episode(&controller, &events, 0, &path);
    state.invoke_play_episode(0);
    let Job::Execute(play) = jobs.try_recv().unwrap() else {
        panic!("missing episode command")
    };
    player.execute(play).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(30)))
        .unwrap();
    controller.podcasts.borrow_mut().playback(&player.status());
    stored(&controller, &events);
    assert!(state.get_episodes().row_data(0).unwrap().playing);

    player
        .execute(Command::PlayAt {
            track: Track::from_path(path).into(),
            position: Duration::from_secs(60),
        })
        .unwrap();
    controller.podcasts.borrow_mut().playback(&player.status());
    // Selection goes through the same FIFO as progress writes.
    state.invoke_select_podcast(0);
    while state.get_loading() {
        stored(&controller, &events);
    }
    let episode = state.get_episodes().row_data(0).unwrap();
    assert_eq!(episode.progress, 0.25);
    assert!(!episode.playing);
}

#[test]
fn stopping_an_episode_preserves_its_resume_position() {
    use toa_core::ports::inbound::Command;
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let mut player = Player::load(
        crate::tests::Output::default(),
        LocalFiles(cached_tags(dir.path().join("covers"))),
        Database::open(&dir.path().join("music.sqlite3")).unwrap(),
    )
    .unwrap();
    let (controller, work, events) = test_controller(&ui, &player);
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "A");
    downloaded_episode(&controller, &events, 0, &dir.path().join("one.mp3"));
    let play = || {
        state.invoke_play_episode(0);
        let Job::Execute(command) = work.try_recv().unwrap() else {
            panic!("missing play command")
        };
        command
    };
    let render = |player: &Player<_, _>| {
        controller.podcasts.borrow_mut().playback(&player.status());
    };
    player.execute(play()).unwrap();
    player
        .execute(Command::Seek(Duration::from_secs(30)))
        .unwrap();
    render(&player);
    player.execute(Command::Stop).unwrap();
    render(&player);
    stored(&controller, &events);
    state.invoke_select_podcast(0);
    stored(&controller, &events);
    assert_eq!(state.get_episodes().row_data(0).unwrap().progress, 0.25);
    assert!(!state.get_episodes().row_data(0).unwrap().playing);
    player.execute(play()).unwrap();
    assert_eq!(player.status().position, Duration::from_secs(30));
    assert_eq!(player.status().listened, Duration::ZERO);
    player
        .execute(Command::Seek(Duration::from_secs(115)))
        .unwrap();
    render(&player);
    render(&player);
    stored(&controller, &events);
    assert!(state.get_episodes().row_data(0).unwrap().played);
    assert_eq!(state.get_podcasts().row_data(0).unwrap().unplayed_count, 0);
}

#[test]
fn opening_podcasts_before_the_storage_reply_loads_private_feeds_on_the_first_visit() {
    use crate::adapters::outbound::podcasts::PodcastStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let mut db = PodcastStore::open(&path).unwrap();
    let FeedFetch::Updated { feed, .. } = feed("Show") else {
        unreachable!()
    };
    db.upsert_feed("https://example.org/rss", &feed, None, None, None, true)
        .unwrap();
    drop(db);

    let ui = test_window();
    let (controller, _, events) = startup_controller(&ui, &test_player(dir.path()), &path);
    let nav = ui.global::<Nav>();
    nav.invoke_go(Screen::Podcasts);
    // Deliver the startup decision only after navigation, without relying on a sleep.
    stored(&controller, &events);
    let state = ui.global::<PodcastState>();
    while state.get_loading() {
        stored(&controller, &events);
    }
    assert_eq!(state.get_podcasts().row_count(), 1);
    assert_eq!(state.get_current_podcast().title, "Show");
    assert_eq!(state.get_episodes().row_count(), 1);
}

#[test]
fn queued_episode_keeps_its_checkpoint_when_it_becomes_current() {
    use toa_core::{domain::Track, ports::inbound::Command};
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let load = || {
        Player::load(
            crate::tests::Output::default(),
            LocalFiles(cached_tags(dir.path().join("covers"))),
            Database::open(&dir.path().join("music.sqlite3")).unwrap(),
        )
        .unwrap()
    };
    let mut player = load();
    let (controller, jobs, events) =
        test_controller_at(&ui, &player, &dir.path().join("podcasts.sqlite3"));
    let state = ui.global::<PodcastState>();
    subscribe(&controller, &events, "Show");
    downloaded_episode(&controller, &events, 0, &dir.path().join("episode.mp3"));
    let take = || {
        let Job::Execute(command) = jobs.try_recv().unwrap() else {
            panic!("missing episode command")
        };
        command
    };
    let render =
        |player: &Player<_, _>| controller.podcasts.borrow_mut().playback(&player.status());
    state.invoke_play_episode(0);
    player.execute(take()).unwrap();
    let checkpoint = Duration::from_secs(30);
    player.execute(Command::Seek(checkpoint)).unwrap();
    render(&player);
    stored(&controller, &events);
    player
        .execute(Command::PlayAt {
            track: Track::from_path(dir.path().join("song.mp3")).into(),
            position: Duration::ZERO,
        })
        .unwrap();
    render(&player);
    state.invoke_enqueue_episode(0, true);
    player.execute(take()).unwrap();
    player.save_session().unwrap();
    let mut restored = load();
    restored.execute(Command::PlayUpcoming(0)).unwrap();
    assert_eq!(restored.status().position, checkpoint);

    player.execute(Command::Next).unwrap();
    render(&player);
    stored(&controller, &events);
    assert_eq!(player.status().position, checkpoint);
    assert_eq!(player.status().listened, Duration::ZERO);
    state.invoke_play_episode(0);
    assert!(matches!(take(), Command::PlayAt {position, ..} if position == checkpoint));
}

#[test]
fn resubscribing_with_a_different_privacy_setting_keeps_one_private_feed() {
    use crate::adapters::outbound::podcasts::PodcastStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let url = "https://example.org/rss";
    let download = dir.path().join("episode.mp3");
    let FeedFetch::Updated { feed, .. } = feed("Show") else {
        unreachable!()
    };
    for private_first in [false, true] {
        let mut db = PodcastStore::open(&path).unwrap();
        db.upsert_feed(url, &feed, None, None, None, private_first)
            .unwrap();
        db.set_episode_position(url, "1", 30, false).unwrap();
        db.set_episode_local_path(url, "1", Some(&download))
            .unwrap();
        db.upsert_feed(url, &feed, None, None, None, !private_first)
            .unwrap();
        drop(db);

        let db = PodcastStore::open(&path).unwrap();
        assert_eq!(db.list_podcasts().unwrap().len(), 1);
        assert!(db.is_private(url).unwrap());
        let episodes = db.list_episodes(url).unwrap();
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].position_secs, 30);
        assert_eq!(episodes[0].local_path.as_ref(), Some(&download));
        db.remove_podcast(url).unwrap();
        assert!(db.list_podcasts().unwrap().is_empty());
    }
}

#[test]
fn unsubscribing_invalidates_visible_and_pending_episode_results() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    ui.global::<super::super::Settings>()
        .set_podcasts_enabled(true);
    subscribe(&controller, &events, "A");
    subscribe(&controller, &events, "B");
    let nav = ui.global::<Nav>();
    let music = ui.global::<Music>();
    nav.invoke_go(Screen::Search);
    nav.set_query("episode".into());
    controller.search_podcast_episodes("episode");
    stored(&controller, &events);
    assert_eq!(music.get_search_episodes().row_count(), 2);
    controller.search_podcast_episodes("episode");
    let delayed = next_stored(&events);
    nav.invoke_go(Screen::Podcasts);
    state.invoke_unsubscribe_selected();
    stored(&controller, &events);
    assert_eq!(state.get_podcasts().row_count(), 1);
    controller.handle(delayed);
    nav.invoke_go(Screen::Search);
    assert!(
        music
            .get_search_episodes()
            .iter()
            .all(|row| row.podcast_title == "A")
    );
    stored(&controller, &events);
    stored(&controller, &events);
    let rows = music.get_search_episodes();
    assert_eq!(rows.row_count(), 1);
    let row = rows.row_data(0).unwrap();
    assert_eq!(row.podcast_title, "A");
    assert_eq!(row.podcast_index, 0);
    music.invoke_open_search_episode(0);
    assert_eq!(state.get_detail_episode_index(), 0);
}
