use super::*;
use crate::adapters::outbound::podcasts::{ParsedEpisode, ParsedFeed};

#[test]
fn listing_legacy_duplicates_merges_the_archive_and_checkpoints_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let store = PodcastStore::open(&path).unwrap();
    // Mimic the two primary keys produced by pre-fix subscriptions.
    store
        .conn
        .execute_batch(
            "INSERT INTO podcasts(feed_url,title,added_at,private)
          VALUES ('rss','Public',1,0), (seal('feed','rss'),'Private',2,1);
         INSERT INTO podcast_episodes(podcast_url,guid,title,audio_url,position_secs,local_path)
          VALUES ('rss','1','Original','audio',45,'local.mp3'),
                 ('rss','2','Archive','old',15,NULL),
                 (seal('feed','rss'),seal('guid','1'),'Updated',seal('audio','new'),10,NULL);",
        )
        .unwrap();
    drop(store);
    for _ in 0..2 {
        let store = PodcastStore::open(&path).unwrap();
        let shows = store.list_podcasts().unwrap();
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].title, "Private");
        assert_eq!(shows[0].episode_count, 2);
        assert!(store.is_private("rss").unwrap());
        let episodes = store.list_episodes("rss").unwrap();
        let first = episodes.iter().find(|e| e.guid == "1").unwrap();
        assert_eq!(first.audio_url, "new");
        assert_eq!(first.position_secs, 45);
        assert_eq!(first.local_path.as_deref(), Some(Path::new("local.mp3")));
        assert!(
            episodes
                .iter()
                .any(|e| e.guid == "2" && e.position_secs == 15)
        );
    }
}

#[test]
fn migrating_private_links_preserves_progress_and_removes_plaintext() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(SCHEMA).unwrap();
    let secret = "https://example.org/private-token";
    db.execute(
        "INSERT INTO podcasts(feed_url,title,added_at,artwork_url,etag) VALUES (?1,'A',0,?1,?1)",
        [secret],
    )
    .unwrap();
    db.execute("INSERT INTO podcast_episodes(podcast_url,guid,title,audio_url,description,local_path,position_secs)
                VALUES (?1,?1,'One',?1,?1,'one.mp3',42)", [secret]).unwrap();
    drop(db);
    for _ in 0..2 {
        let store = PodcastStore::open(&path).unwrap();
        assert_eq!(store.list_podcasts().unwrap()[0].feed_url, secret);
        let ep = &store.list_episodes(secret).unwrap()[0];
        assert_eq!(ep.audio_url, secret);
        assert_eq!(ep.guid, secret);
        assert_eq!(
            store
                .progress_for_path(Path::new("one.mp3"))
                .unwrap()
                .unwrap()
                .position_secs,
            42
        );
    }
    let bytes = std::fs::read(path).unwrap();
    assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
}

fn sample_feed(title: &str, audio: &str) -> ParsedFeed {
    ParsedFeed {
        title: title.into(),
        author: "Host".into(),
        description: "Weekly show".into(),
        artwork_url: "https://localhost/art.jpg".into(),
        episodes: vec![ParsedEpisode {
            guid: "ep-1".into(),
            title: "First".into(),
            description: "Intro".into(),
            artwork_url: String::new(),
            audio_url: audio.into(),
            published_at: "2025-12-20".into(),
            published_ts: 1_766_188_800,
            duration_secs: Some(600),
        }],
    }
}

#[test]
fn stores_updates_and_deletes_podcasts_preserving_episode_state() {
    let feed = sample_feed("Tech Talk", "https://localhost/ep1.mp3");
    let url = "https://localhost/feed.xml";
    let path = Path::new("ep1.mp3");
    for private in [false, true] {
        let mut store = PodcastStore::open(Path::new(":memory:")).unwrap();
        store
            .upsert_feed(url, &feed, None, Some("e1"), None, private)
            .unwrap();
        store
            .set_episode_local_path(url, "ep-1", Some(path))
            .unwrap();
        store.set_episode_position(url, "ep-1", 120, false).unwrap();

        // Refreshing the feed preserves downloaded file path and resume position.
        store
            .upsert_feed(url, &feed, None, Some("e2"), None, private)
            .unwrap();
        let cover = Path::new("cover.jpg");
        store.touch_checked(url, Some(cover)).unwrap();
        let podcasts = store.list_podcasts().unwrap();
        assert_eq!(podcasts.len(), 1);
        assert_eq!(store.is_private(url).unwrap(), private);
        assert_eq!(podcasts[0].etag.as_deref(), Some("e2"));
        assert_eq!(podcasts[0].cover_path.as_deref(), Some(cover));
        assert_eq!(podcasts[0].episode_count, 1);
        assert_eq!(podcasts[0].unplayed_count, 1);

        let episodes = store.list_episodes(url).unwrap();
        assert_eq!(episodes[0].local_path.as_deref(), Some(path));
        assert_eq!(episodes[0].position_secs, 120);
        assert!(store.toggle_episode_played(url, "ep-1").unwrap());
        assert!(!store.toggle_episode_played(url, "ep-1").unwrap());
        assert_eq!(store.list_episodes(url).unwrap()[0].position_secs, 0);

        store.mark_all_played(url).unwrap();
        assert_eq!(store.list_podcasts().unwrap()[0].unplayed_count, 0);
        store.remove_podcast(url).unwrap();
        assert!(store.list_podcasts().unwrap().is_empty());
    }
}

#[test]
fn public_updates_do_not_unlock_unrelated_private_feeds() {
    use rusqlite::functions::FunctionFlags;

    let mut store = PodcastStore::open(Path::new(":memory:")).unwrap();
    let feed = sample_feed("Show", "https://localhost/episode.mp3");
    store
        .upsert_feed("public", &feed, None, None, None, false)
        .unwrap();
    store
        .upsert_feed("private", &feed, None, None, None, true)
        .unwrap();
    // Any attempt to seal a value now fails, as it would with a locked keyring.
    store
        .conn
        .create_scalar_function("seal", 2, FunctionFlags::SQLITE_UTF8, |_| {
            Err::<Vec<u8>, _>(rusqlite::Error::InvalidQuery)
        })
        .unwrap();
    store
        .upsert_feed("public", &feed, None, None, None, false)
        .unwrap();
    store
        .set_episode_position("public", "ep-1", 45, false)
        .unwrap();
    assert_eq!(store.list_episodes("public").unwrap()[0].position_secs, 45);
    assert!(store.list_episodes("private").is_err());
}

#[test]
fn public_feeds_stay_plaintext_while_private_feeds_are_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let mut store = PodcastStore::open(&path).unwrap();
    let public_url = "https://localhost/public-feed.xml";
    let private_url = "https://localhost/secret-token-feed.xml";

    store
        .upsert_feed(
            public_url,
            &sample_feed("Public", "https://localhost/pub.mp3"),
            None,
            None,
            None,
            false,
        )
        .unwrap();
    store
        .upsert_feed(
            private_url,
            &sample_feed("Private", "https://localhost/priv.mp3"),
            None,
            None,
            None,
            true,
        )
        .unwrap();
    drop(store);

    let db = Connection::open(&path).unwrap();
    let public_type: String = db
        .query_row(
            "SELECT typeof(feed_url) FROM podcasts WHERE title = 'Public'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let private_type: String = db
        .query_row(
            "SELECT typeof(feed_url) FROM podcasts WHERE title = 'Private'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(public_type, "text");
    assert_eq!(private_type, "blob");
    drop(db);

    let bytes = std::fs::read(&path).unwrap();
    assert!(
        bytes
            .windows(public_url.len())
            .any(|w| w == public_url.as_bytes())
    );
    assert!(
        !bytes
            .windows(private_url.len())
            .any(|w| w == private_url.as_bytes())
    );

    let store = PodcastStore::open(&path).unwrap();
    let podcasts = store.list_podcasts().unwrap();
    assert_eq!(podcasts.len(), 2);
    assert!(podcasts.iter().any(|p| p.feed_url == public_url));
    assert!(podcasts.iter().any(|p| p.feed_url == private_url));
    assert!(!store.is_private(public_url).unwrap());
    assert!(store.is_private(private_url).unwrap());
    assert_eq!(store.list_episodes(public_url).unwrap().len(), 1);
    assert_eq!(store.list_episodes(private_url).unwrap().len(), 1);
}

#[test]
fn resubscribing_with_a_different_privacy_setting_keeps_one_private_feed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let url = "https://example.org/rss";
    let download = dir.path().join("episode.mp3");
    let feed = sample_feed("Show", "https://example.org/one.mp3");
    for private_first in [false, true] {
        let mut db = PodcastStore::open(&path).unwrap();
        db.upsert_feed(url, &feed, None, None, None, private_first)
            .unwrap();
        db.set_episode_position(url, "ep-1", 30, false).unwrap();
        db.set_episode_local_path(url, "ep-1", Some(&download))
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
