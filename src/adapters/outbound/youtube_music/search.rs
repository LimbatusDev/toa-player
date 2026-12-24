use std::{
    collections::HashSet,
    time::{Duration, SystemTime},
};

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use ureq::{Agent, Body, http::Response};
use url::Url;

use super::{Song, valid_id};

#[derive(Debug, PartialEq)]
pub enum SearchError {
    Unavailable,
    RateLimited,
    InvalidResponse,
    InvalidLink,
    Region,
}

type Result<T> = std::result::Result<T, SearchError>;

pub fn search(query: &str, current: impl Fn() -> bool) -> Result<Vec<Song>> {
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    lookup(&agent, query.trim(), current)
}

fn read(response: std::result::Result<Response<Body>, ureq::Error>) -> Result<Value> {
    let mut response = response.map_err(|_| SearchError::Unavailable)?;
    match response.status().as_u16() {
        200 => response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_json()
            .map_err(|_| SearchError::InvalidResponse),
        429 => Err(SearchError::RateLimited),
        _ => Err(SearchError::Unavailable),
    }
}

fn lookup(agent: &Agent, query: &str, current: impl Fn() -> bool) -> Result<Vec<Song>> {
    if query.is_empty() || !current() {
        return Ok(Vec::new());
    }
    if query.contains("://") {
        // Never send an arbitrary URL, playlist ID, or share token to oEmbed.
        let id = video_id(query).ok_or(SearchError::InvalidLink)?;
        let data = read(
            agent
                .get("https://www.youtube.com/oembed")
                .query("url", format!("https://www.youtube.com/watch?v={id}"))
                .query("format", "json")
                .call(),
        )?;
        let song = Song {
            id,
            title: text(&data["title"]),
            artist: text(&data["author_name"])
                .trim_end_matches(" - Topic")
                .to_owned(),
            album: String::new(),
        };
        return if song.valid() {
            Ok(vec![song])
        } else {
            Err(SearchError::InvalidResponse)
        };
    }
    // The unofficial WEB_REMIX songs filter can change. Do not request the
    // player endpoint or send anything about the local library.
    let now: DateTime<Utc> = SystemTime::now().into();
    let data = read(
        agent
            .post("https://music.youtube.com/youtubei/v1/search?prettyPrint=false")
            .header("Origin", "https://music.youtube.com")
            .send_json(json!({
                "context": {"client": {"clientName": "WEB_REMIX", "hl": "en",
                    "clientVersion": now.format("1.%Y%m%d.01.00").to_string()}},
                "params": "EgWKAQIIAWoMEA4QChADEAQQCRAF",
                "query": query
            })),
    )?;
    let songs = parse(&data)?;
    // The service also returns an ordinary empty shelf in unsupported regions.
    if songs.is_empty()
        && current()
        && let Ok(mut home) = agent
            .get("https://music.youtube.com/")
            .header("Accept-Language", "en")
            .call()
        && let Ok(body) = home
            .body_mut()
            .with_config()
            .limit(32 * 1024)
            .read_to_string()
        && body.contains("YouTube Music is not available in your area")
    {
        return Err(SearchError::Region);
    }
    Ok(songs)
}

fn video_id(input: &str) -> Option<String> {
    let url = Url::parse(input).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let id = match (url.host_str()?, url.path()) {
        ("music.youtube.com" | "www.youtube.com" | "youtube.com", "/watch") => url
            .query_pairs()
            .find(|(key, _)| key == "v")?
            .1
            .into_owned(),
        ("youtu.be", path) => path.strip_prefix('/')?.to_owned(),
        _ => return None,
    };
    valid_id(&id).then_some(id)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().trim().to_owned()
}

fn parse(data: &Value) -> Result<Vec<Song>> {
    let contents = &data["contents"];
    let page = contents
        .pointer("/tabbedSearchResultsRenderer/tabs/0/tabRenderer/content")
        .unwrap_or(contents);
    let sections = page["sectionListRenderer"]["contents"]
        .as_array()
        .ok_or(SearchError::InvalidResponse)?;
    let mut songs = Vec::new();
    let mut seen = HashSet::new();
    let mut empty = sections.is_empty();
    for section in sections {
        if section
            .pointer("/itemSectionRenderer/contents/0/messageRenderer")
            .is_some()
        {
            empty = true;
        }
        let Some(items) = section["musicShelfRenderer"]["contents"].as_array() else {
            continue;
        };
        empty |= items.is_empty();
        for item in items {
            if let Some(song) = parse_song(&item["musicResponsiveListItemRenderer"])
                && seen.insert(song.id.clone())
            {
                songs.push(song);
                if songs.len() == 25 {
                    return Ok(songs);
                }
            }
        }
    }
    if !empty && songs.is_empty() {
        return Err(SearchError::InvalidResponse);
    }
    Ok(songs)
}

fn parse_song(row: &Value) -> Option<Song> {
    let runs = |column: usize| {
        row["flexColumns"][column]["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"]
            .as_array()
    };
    let title = runs(0)?.first()?;
    let id = row["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| title["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str())?;
    let details = runs(1)?;
    let mut artists = Vec::new();
    let mut album = String::new();
    for run in details {
        let browse = &run["navigationEndpoint"]["browseEndpoint"];
        let kind = browse
            .pointer(
                "/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType",
            )
            .and_then(Value::as_str);
        let key = browse["browseId"].as_str().unwrap_or_default();
        if kind == Some("MUSIC_PAGE_TYPE_ARTIST") || key.starts_with("UC") {
            artists.push(text(&run["text"]));
        } else if kind == Some("MUSIC_PAGE_TYPE_ALBUM") || key.starts_with("MPRE") {
            album = text(&run["text"]);
        }
    }
    let artist = if artists.is_empty() {
        let first = details
            .iter()
            .map(|run| text(&run["text"]))
            .find(|s| !matches!(s.as_str(), "" | "Song" | "•" | "·"))?;
        if first.contains(':') && first.chars().all(|c| c.is_ascii_digit() || c == ':') {
            return None;
        }
        first
    } else {
        artists.join(", ")
    };
    let song = Song {
        id: id.into(),
        title: text(&title["text"]),
        artist,
        album,
    };
    song.valid().then_some(song)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock(handler: impl Fn(ureq::http::Uri) -> (u16, String) + Send + Sync + 'static) -> Agent {
        Agent::config_builder()
            .http_status_as_error(false)
            .middleware(
                move |req: ureq::http::Request<ureq::SendBody>,
                      _: ureq::middleware::MiddlewareNext| {
                    let (status, body) = handler(req.uri().clone());
                    Ok(Response::builder()
                        .status(status)
                        .body(Body::builder().data(body))
                        .unwrap())
                },
            )
            .build()
            .into()
    }

    #[test]
    fn songs_have_stable_ids_and_preserve_artists_without_importing_duplicates() {
        let row = json!({"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": "abc-def_G12"},
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[{"text":" Río "}]}}},
                {"musicResponsiveListItemFlexColumnRenderer":{"text":{"runs":[
                    {"text":"Duo","navigationEndpoint":{"browseEndpoint":{"browseId":"UC12"}}},
                    {"text":" & "},
                    {"text":"Sol","navigationEndpoint":{"browseEndpoint":{"browseId":"UC34"}}},
                    {"text":" • "},
                    {"text":"Mar","navigationEndpoint":{"browseEndpoint":{"browseId":"MPRE8"}}}
                ]}}}
            ]
        }});
        let mut bad = row.clone();
        bad["musicResponsiveListItemRenderer"]["playlistItemData"]["videoId"] =
            json!("?path=/file");
        let data = json!({"contents":{"tabbedSearchResultsRenderer":{"tabs":[{"tabRenderer":{"content":{
            "sectionListRenderer":{"contents":[{"musicShelfRenderer":{"contents":[bad,row,row]}}]}
        }}}]}}});
        let result = parse(&data).unwrap();
        assert_eq!(
            result,
            [Song {
                id: "abc-def_G12".into(),
                title: "Río".into(),
                artist: "Duo, Sol".into(),
                album: "Mar".into()
            }]
        );
        assert_eq!(
            result[0].web_url().unwrap(),
            "https://music.youtube.com/watch?v=abc-def_G12"
        );
        assert_eq!(
            parse(&json!({"contents":{}})),
            Err(SearchError::InvalidResponse)
        );
    }

    #[test]
    fn links_are_normalized_before_requesting_only_public_metadata() {
        let agent = mock(|uri| {
            assert_eq!(uri.host(), Some("www.youtube.com"));
            assert_eq!(uri.path(), "/oembed");
            assert!(!uri.query().unwrap().contains("private"));
            assert!(uri.query().unwrap().contains("abc-def_G12"));
            (
                200,
                json!({"title":"Song","author_name":"Artist - Topic"}).to_string(),
            )
        });
        let songs = lookup(
            &agent,
            "https://music.youtube.com/watch?v=abc-def_G12&list=private",
            || true,
        )
        .unwrap();
        assert_eq!(songs[0].artist, "Artist");
        assert_eq!(songs[0].id, "abc-def_G12");
        assert_eq!(
            video_id("https://youtu.be/abc-def_G12?si=ignored").as_deref(),
            Some("abc-def_G12")
        );
        for bad in [
            "https://other.invalid/watch?v=abc-def_G12",
            "https://music.youtube.com/watch?v=short",
            "https://music.youtube.com/playlist?list=abc-def_G12",
        ] {
            assert_eq!(lookup(&agent, bad, || true), Err(SearchError::InvalidLink));
        }
    }

    #[test]
    fn cancelled_or_empty_queries_make_no_requests_and_region_errors_are_distinct() {
        let agent = mock(|_| panic!("unexpected network request"));
        assert_eq!(lookup(&agent, "", || true).unwrap(), []);
        assert_eq!(lookup(&agent, "query", || false).unwrap(), []);
        let agent = mock(|uri| match uri.path() {
            "/youtubei/v1/search" => (
                200,
                json!({"contents":{"sectionListRenderer":{"contents":[]}}}).to_string(),
            ),
            "/" => (200, "YouTube Music is not available in your area".into()),
            _ => panic!("unexpected endpoint"),
        });
        assert_eq!(lookup(&agent, "query", || true), Err(SearchError::Region));
        let agent = mock(|_| (429, String::new()));
        assert_eq!(
            lookup(&agent, "query", || true),
            Err(SearchError::RateLimited)
        );
    }
}
