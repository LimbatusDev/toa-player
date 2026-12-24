use std::collections::HashSet;

use serde_json::Value;
use ureq::{Agent, Body};
use url::Url;

use super::{Song, valid_id};

#[derive(Debug, PartialEq)]
pub enum SearchError {
    SignIn,
    Expired,
    Denied,
    Unavailable,
    RateLimited,
    InvalidResponse,
    InvalidLink,
    Account(super::AccountError),
}

// Keep URL-like input out of both text search and the browser fallback,
// including invalid or scheme-relative links.
pub fn is_link(query: &str) -> bool {
    query.contains("://") || query.trim_start().starts_with("//")
}

pub(super) fn search(
    agent: &Agent,
    query: &str,
    access: Option<&str>,
    current: &dyn Fn() -> bool,
) -> Result<Vec<Song>, SearchError> {
    let query = query.trim();
    if query.is_empty() || !current() {
        return Ok(Vec::new());
    }
    let (request, link) = if is_link(query) {
        // Never send an arbitrary URL, playlist ID, or share token to oEmbed.
        let id = video_id(query).ok_or(SearchError::InvalidLink)?;
        let request = agent
            .get("https://www.youtube.com/oembed")
            .query("url", format!("https://www.youtube.com/watch?v={id}"))
            .query("format", "json");
        (request, Some(id))
    } else {
        let access = access
            .filter(|token| !token.trim().is_empty())
            .ok_or(SearchError::SignIn)?;
        let request = agent
            .get("https://www.googleapis.com/youtube/v3/search")
            .header("Authorization", format!("Bearer {access}"))
            .query_pairs([
                ("part", "snippet"),
                ("type", "video"),
                ("videoCategoryId", "10"),
                ("maxResults", "25"),
                ("q", query),
            ]);
        (request, None)
    };
    let mut response = request
        .config()
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .call()
        .map_err(|_| SearchError::Unavailable)?;
    match response.status().as_u16() {
        200 => {}
        429 => return Err(SearchError::RateLimited),
        // A private or missing video says nothing about the OAuth session.
        400 | 401 | 403 | 404 if link.is_some() => return Err(SearchError::InvalidLink),
        401 => return Err(SearchError::Expired),
        403 => return Err(forbidden(response.body_mut())),
        _ => return Err(SearchError::Unavailable),
    }
    let data: Value = response
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_json()
        .map_err(|_| SearchError::InvalidResponse)?;
    if let Some(id) = link {
        let mut song =
            song(&id, &data["title"], &data["author_name"]).ok_or(SearchError::InvalidResponse)?;
        song.thumbnail = data["thumbnail_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        return Ok(vec![song]);
    }
    parse(&data)
}

fn forbidden(body: &mut Body) -> SearchError {
    let data = body
        .with_config()
        .limit(16 * 1024)
        .read_json::<Value>()
        .unwrap_or_default();
    let error = &data["error"];
    let mut reasons = error["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["reason"].as_str());
    if error["status"] == "RESOURCE_EXHAUSTED"
        || reasons.any(|reason| {
            matches!(
                reason,
                "quotaExceeded"
                    | "dailyLimitExceeded"
                    | "rateLimitExceeded"
                    | "userRateLimitExceeded"
            )
        })
    {
        SearchError::RateLimited
    } else {
        SearchError::Denied
    }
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

fn parse(data: &Value) -> Result<Vec<Song>, SearchError> {
    let items = data["items"]
        .as_array()
        .ok_or(SearchError::InvalidResponse)?;
    let mut seen = HashSet::new();
    let songs: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let id = &item["id"];
            if id.get("kind").is_some_and(|kind| kind != "youtube#video") {
                return None;
            }
            let id = id["videoId"].as_str()?;
            let snippet = &item["snippet"];
            let mut song = song(id, &snippet["title"], &snippet["channelTitle"])?;
            song.thumbnail = super::library::thumbnail(snippet);
            seen.insert(id).then_some(song)
        })
        .take(25)
        .collect();
    if !items.is_empty() && songs.is_empty() {
        return Err(SearchError::InvalidResponse);
    }
    Ok(songs)
}

fn song(id: &str, title: &Value, artist: &Value) -> Option<Song> {
    let song = Song {
        id: id.into(),
        title: title.as_str()?.trim().to_owned(),
        artist: artist
            .as_str()?
            .trim()
            .trim_end_matches(" - Topic")
            .to_owned(),
        album: String::new(),
        thumbnail: String::new(),
    };
    song.valid().then_some(song)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use ureq::{
        SendBody,
        http::{Request, Response},
        middleware::MiddlewareNext,
    };

    fn mock(handler: impl Fn(Request<SendBody>) -> (u16, Value) + Send + Sync + 'static) -> Agent {
        Agent::config_builder()
            .middleware(move |req: Request<SendBody>, _: MiddlewareNext| {
                let (status, body) = handler(req);
                Ok(Response::builder()
                    .status(status)
                    .body(Body::builder().data(body.to_string()))
                    .unwrap())
            })
            .build()
            .into()
    }

    #[test]
    fn text_search_uses_oauth_for_one_page_of_music_videos() {
        let agent = mock(|req| {
            assert_eq!(req.method(), "GET");
            assert_eq!(req.headers()["authorization"], "Bearer private-access");
            let uri = req.uri();
            assert_eq!(uri.scheme_str(), Some("https"));
            assert_eq!(uri.host(), Some("www.googleapis.com"));
            assert_eq!(uri.path(), "/youtube/v3/search");
            assert!(!uri.to_string().contains("private-access"));
            let url = Url::parse(&uri.to_string()).unwrap();
            let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(query.len(), 5);
            assert_eq!(query["part"], "snippet");
            assert_eq!(query["type"], "video");
            assert_eq!(query["videoCategoryId"], "10");
            assert_eq!(query["maxResults"], "25");
            assert_eq!(query["q"], "Río & Sol + #1");
            (
                200,
                json!({"nextPageToken":"ignored","items":[
                    {"id":{"kind":"youtube#video","videoId":"abc-def_G12"},
                     "snippet":{"title":" Río ","channelTitle":" Duo - Topic ",
                        "thumbnails":{"medium":{"url":"https://i.ytimg.com/vi/abc-def_G12/mqdefault.jpg"}}}},
                    {"id":{"kind":"youtube#video","videoId":"12345678901"},
                     "snippet":{"title":"Sol","channelTitle":"Band"}}
                ]}),
            )
        });
        let access = Some("private-access");
        let songs = search(&agent, " Río & Sol + #1 ", access, &|| true).unwrap();
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].title, "Río");
        assert_eq!(songs[0].artist, "Duo");
        assert_eq!(
            songs[0].thumbnail,
            "https://i.ytimg.com/vi/abc-def_G12/mqdefault.jpg"
        );
        assert!(songs[0].album.is_empty());
        assert_eq!(
            songs[0].web_url().unwrap(),
            "https://music.youtube.com/watch?v=abc-def_G12"
        );
        assert_eq!(songs[1].artist, "Band");
        assert_eq!(songs[1].id, "12345678901");
    }

    #[test]
    fn thumbnail_requests_are_public_and_confined_to_the_image_host() {
        use super::super::video_thumbnail;
        let agent = mock(|req| {
            assert_eq!(
                req.uri(),
                "https://i.ytimg.com/vi/abc-def_G12/mqdefault.jpg"
            );
            assert!(!req.headers().contains_key("authorization"));
            (404, Value::Null)
        });
        for url in [
            "http://i.ytimg.com/vi/abc-def_G12/default.jpg",
            "https://i.ytimg.com@other.invalid/vi/abc-def_G12/default.jpg",
            "https://localhost/vi/abc-def_G12/default.jpg",
            "https://i.ytimg.com:8443/vi/abc-def_G12/default.jpg",
            "https://i.ytimg.com/vi/abc-def_G12/mqdefault.jpg",
        ] {
            assert!(video_thumbnail(&agent, url).is_none());
        }
    }

    #[test]
    fn filters_non_videos_invalid_metadata_and_duplicate_ids() {
        let agent = mock(|_| {
            (
                200,
                json!({"items":[
                    {"id":{"kind":"youtube#playlist","videoId":"12345678901"},
                     "snippet":{"title":"Mix","channelTitle":"Duo"}},
                    {"id":{"videoId":"?path=/file"},"snippet":{"title":"Bad","channelTitle":"Duo"}},
                    {"id":{"videoId":"12345678901"},"snippet":{"title":"  ","channelTitle":"Duo"}},
                    {"id":{"videoId":"abc-def_G12"},"snippet":{"title":"Missing artist"}},
                    {"id":{"videoId":"abc-def_G12"},"snippet":{"title":"First","channelTitle":"Duo"}},
                    {"id":{"videoId":"abc-def_G12"},"snippet":{"title":"Repeat","channelTitle":"Duo"}}
                ]}),
            )
        });
        let songs = search(&agent, "Duo", Some("token"), &|| true).unwrap();
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].title, "First");
    }

    #[test]
    fn links_only_send_the_canonical_public_url_even_when_signed_in() {
        let agent = mock(|req| {
            assert_eq!(req.method(), "GET");
            assert!(!req.headers().contains_key("authorization"));
            let uri = req.uri();
            assert_eq!(uri.scheme_str(), Some("https"));
            assert_eq!(uri.host(), Some("www.youtube.com"));
            assert_eq!(uri.path(), "/oembed");
            assert!(!uri.to_string().contains("private"));
            let url = Url::parse(&uri.to_string()).unwrap();
            let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
            assert_eq!(query.len(), 2);
            assert_eq!(query["format"], "json");
            assert_eq!(query["url"], "https://www.youtube.com/watch?v=abc-def_G12");
            (200, json!({"title":"Song","author_name":"Artist - Topic"}))
        });
        for (query, access) in [
            (
                "https://music.youtube.com/watch?v=abc-def_G12&list=private",
                Some("private-access"),
            ),
            ("https://youtu.be/abc-def_G12?si=private-share", None),
        ] {
            let songs = search(&agent, query, access, &|| true).unwrap();
            assert_eq!(songs[0].artist, "Artist");
            assert_eq!(songs[0].id, "abc-def_G12");
        }
    }

    #[test]
    fn no_requests_for_invalid_links_empty_cancelled_or_signed_out_text_searches() {
        let agent = mock(|_| panic!("unexpected network request"));
        assert_eq!(search(&agent, "  ", None, &|| true).unwrap(), []);
        assert_eq!(
            search(&agent, "query", Some("token"), &|| false).unwrap(),
            []
        );
        for access in [None, Some("  ")] {
            assert_eq!(
                search(&agent, "query", access, &|| true),
                Err(SearchError::SignIn)
            );
        }
        for bad in [
            "https://other.invalid/watch?v=abc-def_G12",
            "//other.invalid/watch?v=abc-def_G12",
            "http://youtu.be/abc-def_G12",
            "https://user@youtu.be/abc-def_G12",
            "https://youtu.be:444/abc-def_G12",
            "https://music.youtube.com/watch?v=short",
            "https://music.youtube.com/playlist?list=abc-def_G12",
        ] {
            assert_eq!(
                search(&agent, bad, Some("token"), &|| true),
                Err(SearchError::InvalidLink)
            );
        }
    }

    #[test]
    fn empty_page_is_valid_and_does_not_trigger_a_fallback() {
        let agent = mock(|req| {
            assert_eq!(req.uri().path(), "/youtube/v3/search");
            (200, json!({"items":[]}))
        });
        assert_eq!(
            search(&agent, "query", Some("token"), &|| true).unwrap(),
            []
        );
    }

    #[test]
    fn only_api_auth_errors_require_refresh_and_quota_errors_are_distinct() {
        use SearchError::*;

        let reason = |reason: &str| json!({"error":{"errors":[{"reason":reason}]}});
        for (status, body, expected) in [
            (401, Value::Null, Expired),
            (403, reason("quotaExceeded"), RateLimited),
            (403, reason("dailyLimitExceeded"), RateLimited),
            (403, reason("rateLimitExceeded"), RateLimited),
            (403, reason("userRateLimitExceeded"), RateLimited),
            (
                403,
                json!({"error":{"status":"RESOURCE_EXHAUSTED"}}),
                RateLimited,
            ),
            (403, reason("forbidden"), Denied),
            (429, Value::Null, RateLimited),
            (503, Value::Null, Unavailable),
            (200, json!({}), InvalidResponse),
            (200, json!({"items":[{}]}), InvalidResponse),
        ] {
            let agent = mock(move |_| (status, body.clone()));
            assert_eq!(
                search(&agent, "query", Some("token"), &|| true),
                Err(expected)
            );
        }
        let agent = mock(|_| (401, Value::Null));
        assert_eq!(
            search(
                &agent,
                "https://youtu.be/abc-def_G12",
                Some("token"),
                &|| true
            ),
            Err(InvalidLink)
        );
    }
}
