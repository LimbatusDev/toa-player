use super::super::{PodcastState, podcasts::PodcastEvent};
use super::*;
use crate::adapters::outbound::podcasts::{FeedFetch, rss};

fn feed(title: &str) -> FeedFetch {
    let xml = format!(
        r#"<rss xmlns:itunes="urn:itunes:podcast"><channel><title>{title}</title><item>
        <guid>1</guid><title>Épisode</title><itunes:duration>120</itunes:duration>
        <enclosure url="https://example.org/one.mp3"/>
        </item></channel></rss>"#
    );
    FeedFetch::Updated {
        feed: rss::parse(&xml).unwrap(),
        etag: None,
        last_modified: None,
    }
}

fn subscribe(controller: &Controller, name: &str) {
    controller.handle_podcast_event(PodcastEvent::Subscribed {
        feed_url: name.into(),
        result: Ok(feed(name)),
        cover_path: None,
    });
}

#[test]
fn late_refresh_does_not_restore_an_unsubscribed_show_or_change_selection() {
    let dir = tempfile::tempdir().unwrap();
    let ui = test_window();
    let (controller, _, _) = test_controller(&ui, &test_player(dir.path()));
    let state = ui.global::<PodcastState>();
    subscribe(&controller, "A");
    subscribe(&controller, "B");
    state.invoke_refresh_selected();
    state.invoke_unsubscribe_selected();
    controller.handle_podcast_event(PodcastEvent::Refreshed {
        updates: vec![("B".into(), Ok(feed("B")), None)],
        silent: false,
    });
    assert_eq!(state.get_podcasts().row_count(), 1);
    assert_eq!(state.get_selected_index(), 0);
    assert_eq!(state.get_podcasts().row_data(0).unwrap().title, "A");
}
