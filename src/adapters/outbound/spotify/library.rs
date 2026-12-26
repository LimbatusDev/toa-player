use std::{sync::Arc, time::Duration};

use serde_json::Value;
use toa_core::domain::{Track, TrackId};
use ureq::Agent;

use super::{Error, Result, source};

#[derive(Clone)]
pub enum Collection {
    Liked,
    Albums,
    Playlists,
    Album {
        id: String,
        name: String,
        date: String,
        image: String,
    },
    Playlist(String),
}

pub struct Row {
    pub title: String,
    pub detail: String,
    pub link: String,
    pub image: String,
    pub track: Option<Arc<Track>>,
    pub open: Option<Collection>,
}

pub struct Page {
    pub rows: Vec<Row>,
    pub next: Option<usize>,
}

fn valid_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub(super) fn load(
    agent: &Agent,
    token: &str,
    collection: &Collection,
    offset: usize,
) -> Result<Page> {
    // Never follow pagination URLs with bearer credentials.
    let path = match collection {
        Collection::Liked => "me/tracks".into(),
        Collection::Albums => "me/albums".into(),
        Collection::Playlists => "me/playlists".into(),
        Collection::Album { id, .. } if valid_id(id) => format!("albums/{id}/tracks"),
        Collection::Playlist(id) if valid_id(id) => format!("playlists/{id}/items"),
        _ => return Err(Error::Unavailable),
    };
    let mut response = agent
        .get(format!(
            "https://api.spotify.com/v1/{path}?limit=50&offset={offset}"
        ))
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .map_err(|_| Error::Network)?;
    match response.status().as_u16() {
        200 => {}
        401 => return Err(Error::Expired),
        403 | 404 => return Err(Error::Unavailable),
        429 => return Err(Error::RateLimited),
        _ => return Err(Error::Network),
    }
    let page: Value = response
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_json()
        .map_err(|_| Error::Network)?;
    let items = page["items"].as_array().ok_or(Error::Network)?;
    Ok(Page {
        next: (!items.is_empty() && page["next"].is_string()).then_some(offset + items.len()),
        rows: items
            .iter()
            .filter_map(|item| row(collection, item))
            .collect(),
    })
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn artists(v: &Value) -> String {
    v["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|artist| artist["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn row(collection: &Collection, item: &Value) -> Option<Row> {
    let v = match collection {
        Collection::Liked => &item["track"],
        Collection::Albums => &item["album"],
        Collection::Playlist(_) => item.get("item").unwrap_or(&item["track"]),
        _ => item,
    };
    let id = v["id"].as_str().filter(|id| valid_id(id))?.to_owned();
    let title = v["name"].as_str()?.to_owned();
    let link = |kind| format!("https://open.spotify.com/{kind}/{id}");
    if matches!(collection, Collection::Albums | Collection::Playlists) {
        let image = text(&v["images"][0]["url"]);
        let (detail, link, open) = if matches!(collection, Collection::Albums) {
            let date = text(&v["release_date"]);
            (
                format!("{} · {date}", artists(v)),
                link("album"),
                Collection::Album {
                    id,
                    name: title.clone(),
                    date,
                    image: image.clone(),
                },
            )
        } else {
            (
                text(&v["owner"]["display_name"]),
                link("playlist"),
                Collection::Playlist(id),
            )
        };
        return Some(Row {
            title,
            detail,
            link,
            image,
            open: Some(open),
            track: None,
        });
    }
    if v["type"] != "track" || v["is_local"] == true || v["is_playable"] == false {
        return None;
    }
    let (album, date, image) = match collection {
        Collection::Album {
            name, date, image, ..
        } => (name.clone(), date.clone(), image.clone()),
        _ => (
            text(&v["album"]["name"]),
            text(&v["album"]["release_date"]),
            text(&v["album"]["images"][0]["url"]),
        ),
    };
    let artist = artists(v);
    let detail = [artist.as_str(), &album, &date]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let link = link("track");
    let track = Track {
        id: TrackId::Remote {
            source: source(),
            item: id,
        },
        title: title.clone(),
        // Keep the local scrobbling/Discord integrations out of this session.
        title_tagged: false,
        album,
        artist,
        year: date.get(..4).and_then(|year| year.parse().ok()),
        number: v["track_number"].as_u64().and_then(|n| n.try_into().ok()),
        duration: v["duration_ms"].as_u64().map(Duration::from_millis),
        ..Default::default()
    };
    Some(Row {
        title,
        detail,
        link,
        image,
        track: Some(Arc::new(track)),
        open: None,
    })
}

/// Artwork stays in memory. Never send a Spotify token to the image host.
pub fn artwork(url: &str) -> Option<image::RgbaImage> {
    let key = url.strip_prefix("https://i.scdn.co/image/")?;
    if key.is_empty() || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut response = super::agent().get(url).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let data = response
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_saved_and_playlist_items_without_exposing_local_or_unavailable_tracks() {
        let track = json!({"type":"track","id":"0123456789abcdefghijkl","name":"Example","artists":[{"name":"One"},{"name":"Two"}],"album":{"name":"Test","release_date":"2025-04"},"duration_ms":130000});
        let liked = row(&Collection::Liked, &json!({"track":track}))
            .unwrap()
            .track
            .unwrap();
        assert_eq!(liked.artist, "One, Two");
        assert_eq!(liked.year, Some(2025));
        assert!(!liked.title_tagged);
        let list = Collection::Playlist(String::new());
        assert_eq!(
            row(&list, &json!({"item":track})).unwrap().track,
            Some(liked)
        );
        for (key, value) in [
            ("type", json!("episode")),
            ("is_local", json!(true)),
            ("is_playable", json!(false)),
            ("id", json!("../me")),
        ] {
            let mut bad = track.clone();
            bad[key] = value;
            assert!(row(&list, &json!({"item":bad})).is_none());
        }
        assert!(row(&list, &json!({"item":null})).is_none());
    }
}
