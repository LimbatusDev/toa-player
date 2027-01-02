use super::*;
use crate::adapters::outbound::podcasts::ParsedEpisode;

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
    db.execute("INSERT INTO podcasts(feed_url,title,added_at,artwork_url,etag) VALUES (?1,'A',0,?1,?1)", [secret]).unwrap();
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

#[test]
fn stores_updates_and_deletes_podcasts_preserving_episode_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = PodcastStore::open(&dir.path().join("podcasts.sqlite3")).unwrap();
    let feed = ParsedFeed {
        title: "Tech Talk".into(),
        author: "Host".into(),
        description: "Weekly show".into(),
        artwork_url: "https://localhost/art.jpg".into(),
        episodes: vec![ParsedEpisode {
            guid: "ep-1".into(),
            title: "First".into(),
            description: "Intro".into(),
            artwork_url: String::new(),
            audio_url: "https://localhost/ep1.mp3".into(),
            published_at: "2025-12-20".into(),
            published_ts: 1_766_188_800,
            duration_secs: Some(600),
        }],
    };

    store
        .upsert_feed(
            "https://localhost/feed.xml",
            &feed,
            None,
            Some("e1"),
            None,
            false,
        )
        .unwrap();
    store
        .set_episode_local_path(
            "https://localhost/feed.xml",
            "ep-1",
            Some(Path::new("/tmp/ep1.mp3")),
        )
        .unwrap();
    store
        .set_episode_position("https://localhost/feed.xml", "ep-1", 120, false)
        .unwrap();

    // Refreshing the feed preserves downloaded file path and resume position.
    store
        .upsert_feed(
            "https://localhost/feed.xml",
            &feed,
            None,
            Some("e2"),
            None,
            false,
        )
        .unwrap();
    let podcasts = store.list_podcasts().unwrap();
    assert_eq!(podcasts.len(), 1);
    assert!(!store.is_private("https://localhost/feed.xml").unwrap());
    assert_eq!(podcasts[0].episode_count, 1);
    assert_eq!(podcasts[0].unplayed_count, 1);

    let episodes = store.list_episodes("https://localhost/feed.xml").unwrap();
    assert_eq!(
        episodes[0].local_path.as_deref(),
        Some(Path::new("/tmp/ep1.mp3"))
    );
    assert_eq!(episodes[0].position_secs, 120);

    let toggle = || store.toggle_episode_played("https://localhost/feed.xml", "ep-1");
    assert!(toggle().unwrap());
    assert!(!toggle().unwrap());
    let episodes = store.list_episodes("https://localhost/feed.xml").unwrap();
    assert_eq!(episodes[0].position_secs, 0);

    store.mark_all_played("https://localhost/feed.xml").unwrap();
    assert_eq!(store.list_podcasts().unwrap()[0].unplayed_count, 0);

    store.remove_podcast("https://localhost/feed.xml").unwrap();
    assert!(store.list_podcasts().unwrap().is_empty());
}

#[test]
fn public_feeds_stay_plaintext_while_private_feeds_are_encrypted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("podcasts.sqlite3");
    let mut store = PodcastStore::open(&path).unwrap();
    let public_url = "https://localhost/public-feed.xml";
    let private_url = "https://localhost/secret-token-feed.xml";
    let feed = |title: &str, audio: &str| ParsedFeed {
        title: title.into(),
        author: "Host".into(),
        description: "Show".into(),
        artwork_url: "https://localhost/art.jpg".into(),
        episodes: vec![ParsedEpisode {
            guid: format!("{title}-1"),
            title: "First".into(),
            description: "Intro".into(),
            artwork_url: String::new(),
            audio_url: audio.into(),
            published_at: "2025-12-20".into(),
            published_ts: 1_766_188_800,
            duration_secs: Some(600),
        }],
    };

    store
        .upsert_feed(
            public_url,
            &feed("Public", "https://localhost/pub.mp3"),
            None,
            None,
            None,
            false,
        )
        .unwrap();
    store
        .upsert_feed(
            private_url,
            &feed("Private", "https://localhost/priv.mp3"),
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

