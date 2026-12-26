//! Podcast directory search via the Apple iTunes Search API.

use serde_json::Value;

use super::{PodcastError, SearchResult};

const ITUNES_SEARCH_API: &str = "https://itunes.apple.com/search";
const BODY_LIMIT: u64 = 1024 * 1024;

pub fn search(query: &str) -> Result<Vec<SearchResult>, PodcastError> {
    let term = query.trim();
    if term.is_empty() {
        return Ok(Vec::new());
    }
    let http = crate::adapters::outbound::http_agent_with_timeout(
        5,
        std::time::Duration::from_secs(15),
    );
    let mut response = http
        .get(ITUNES_SEARCH_API)
        .query_pairs([
            ("media", "podcast"),
            ("entity", "podcast"),
            ("limit", "20"),
            ("term", term),
        ])
        .call()
        .map_err(|e| PodcastError::Network(e.to_string()))?;
    let status = response.status().as_u16();
    if !(200..=299).contains(&status) {
        return Err(PodcastError::Network(format!("HTTP {status}")));
    }
    let value = response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .read_json::<Value>()
        .map_err(|e| PodcastError::Network(e.to_string()))?;
    Ok(parse_results(&value))
}

fn parse_results(value: &Value) -> Vec<SearchResult> {
    let Some(items) = value["results"].as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let feed_url = item["feedUrl"].as_str()?.trim();
            if !(feed_url.starts_with("http://") || feed_url.starts_with("https://")) {
                return None;
            }
            let title = item["collectionName"]
                .as_str()
                .or_else(|| item["trackName"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_owned();
            let author = item["artistName"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let artwork_url = item["artworkUrl600"]
                .as_str()
                .or_else(|| item["artworkUrl100"].as_str())
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let genre = item["primaryGenreName"]
                .as_str()
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            Some(SearchResult {
                title,
                author,
                feed_url: feed_url.to_owned(),
                artwork_url,
                genre,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_itunes_search_json_and_skips_entries_without_feed_url() {
        let json: Value = serde_json::json!({
            "resultCount": 2,
            "results": [
                {
                    "collectionName": "Syntax - Tasty Web Development Treats",
                    "artistName": "Wes Bos & Scott Tolinski",
                    "feedUrl": "https://localhost/rss",
                    "artworkUrl100": "https://localhost/100.jpg",
                    "artworkUrl600": "https://localhost/600.jpg",
                    "primaryGenreName": "Technology",
                    "trackCount": 750
                },
                {
                    "collectionName": "No Feed Show",
                    "artistName": "Nobody"
                }
            ]
        });
        let results = parse_results(&json);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Syntax - Tasty Web Development Treats");
        assert_eq!(results[0].author, "Wes Bos & Scott Tolinski");
        assert_eq!(results[0].feed_url, "https://localhost/rss");
        assert_eq!(results[0].artwork_url, "https://localhost/600.jpg");
    }
}
