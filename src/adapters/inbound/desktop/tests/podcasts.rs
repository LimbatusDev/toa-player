mod downloads;
mod playback;

use super::super::{PodcastState, Settings, podcasts::PodcastEvent};
use super::*;
use crate::adapters::outbound::podcasts::{FeedFetch, PodcastStore, rss};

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
    let db = PodcastStore::open(&path).unwrap();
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
fn opening_podcasts_before_the_storage_reply_loads_private_feeds_on_the_first_visit() {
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
fn unsubscribing_invalidates_visible_and_pending_episode_results() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, events) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    ui.global::<Settings>().set_podcasts_enabled(true);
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
