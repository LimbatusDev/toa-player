//! RSS 2.0 + iTunes podcast feed parser using `roxmltree`.

use roxmltree::{Document, Node};

use super::{ParsedEpisode, ParsedFeed, PodcastError};

pub fn parse(xml: &str) -> Result<ParsedFeed, PodcastError> {
    let doc = Document::parse(xml).map_err(|e| PodcastError::InvalidFeed(e.to_string()))?;
    let channel = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "channel")
        .ok_or_else(|| PodcastError::InvalidFeed("Missing <channel> element".into()))?;

    let title = child_text(channel, "title")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled podcast".into());
    let author = itunes_child_text(channel, "author")
        .or_else(|| child_text(channel, "managingEditor"))
        .unwrap_or_default();
    let description = itunes_child_text(channel, "summary")
        .or_else(|| child_text(channel, "description"))
        .map(|s| strip_html(&s))
        .unwrap_or_default();
    let artwork_url = extract_artwork(channel).unwrap_or_default();

    let mut episodes = Vec::new();
    for item in channel
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
    {
        if let Some(episode) = parse_episode(item) {
            episodes.push(episode);
        }
    }

    Ok(ParsedFeed {
        title,
        author,
        description,
        artwork_url,
        episodes,
    })
}

fn parse_episode(item: Node<'_, '_>) -> Option<ParsedEpisode> {
    let enclosure = item
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "enclosure")?;
    let audio_url = enclosure
        .attribute("url")
        .map(str::trim)
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))?
        .to_owned();

    let title = child_text(item, "title")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Untitled episode".into());
    let guid = child_text(item, "guid")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| audio_url.clone());
    let description = [
        content_encoded_text(item),
        child_text(item, "description"),
        itunes_child_text(item, "summary"),
    ]
    .into_iter()
    .flatten()
    .map(|s| strip_html(&s))
    .filter(|s| !s.is_empty())
    .max_by_key(String::len)
    .unwrap_or_default();
    let artwork_url = extract_artwork(item).unwrap_or_default();
    let raw_date = child_text(item, "pubDate").unwrap_or_default();
    let (published_at, published_ts) = parse_rfc2822_date(&raw_date);
    let duration_secs = itunes_child_text(item, "duration").and_then(|s| parse_duration(&s));

    Some(ParsedEpisode {
        guid,
        title,
        description,
        artwork_url,
        audio_url,
        published_at,
        published_ts,
        duration_secs,
    })
}

fn is_itunes_ns(ns: Option<&str>) -> bool {
    ns.is_some_and(|uri| uri.contains("itunes"))
}

fn child_text(parent: Node<'_, '_>, name: &str) -> Option<String> {
    parent
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == name && n.tag_name().namespace().is_none()
        })
        .and_then(|n| n.text())
        .map(|t| t.trim().to_owned())
}

fn itunes_child_text(parent: Node<'_, '_>, name: &str) -> Option<String> {
    parent
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == name && is_itunes_ns(n.tag_name().namespace())
        })
        .and_then(|n| n.text())
        .map(|t| t.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn content_encoded_text(parent: Node<'_, '_>) -> Option<String> {
    parent
        .children()
        .find(|n| {
            n.is_element()
                && n.tag_name().name() == "encoded"
                && n.tag_name()
                    .namespace()
                    .is_some_and(|uri| uri.contains("content"))
        })
        .and_then(|n| n.text())
        .map(|t| t.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn extract_artwork(channel: Node<'_, '_>) -> Option<String> {
    if let Some(url) = channel
        .children()
        .find(|n| {
            n.is_element()
                && n.tag_name().name() == "image"
                && is_itunes_ns(n.tag_name().namespace())
        })
        .and_then(|n| n.attribute("href"))
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        return Some(url.to_owned());
    }
    channel
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == "image" && n.tag_name().namespace().is_none()
        })
        .and_then(|img| child_text(img, "url"))
        .filter(|u| !u.is_empty())
}

pub fn parse_duration(raw: &str) -> Option<u64> {
    let mut parts = raw.trim().rsplit(':');
    let seconds = parts.next()?.parse::<f64>().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let minutes = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let hours = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let total = hours
        .checked_mul(3600)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds.round() as u64)?;
    // SQLite stores episode durations as signed integers.
    (parts.next().is_none() && total <= i64::MAX as u64).then_some(total)
}

/// Parses common RFC 2822 RSS `pubDate` values (e.g. `Mon, 22 Dec 2025 14:30:00 +0000`)
/// into a short human-readable date (`YYYY-MM-DD`) and sortable Unix timestamp.
pub fn parse_rfc2822_date(raw: &str) -> (String, i64) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), 0);
    }
    let without_weekday = trimmed
        .split_once(',')
        .map_or(trimmed, |(_, rest)| rest.trim());
    let mut parts = without_weekday.split_whitespace();
    let Some(day) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return (trimmed.to_owned(), 0);
    };
    let Some(month) = parts.next().and_then(parse_month) else {
        return (trimmed.to_owned(), 0);
    };
    let Some(year) = parts.next().and_then(|s| s.parse::<i32>().ok()) else {
        return (trimmed.to_owned(), 0);
    };
    let (hour, min, sec) = parts
        .next()
        .and_then(|time| {
            let mut t = time.split(':');
            let h = t.next()?.parse::<u32>().ok()?;
            let m = t.next()?.parse::<u32>().ok()?;
            let s = t.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
            Some((h, m, s))
        })
        .unwrap_or((0, 0, 0));

    let days = days_from_civil(year, month, day);
    let ts = days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec);
    (format!("{year:04}-{month:02}-{day:02}"), ts)
}

fn parse_month(s: &str) -> Option<u32> {
    match s.get(..3)?.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn strip_html(input: &str) -> String {
    let mut normalized = String::with_capacity(input.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' => {
                in_tag = false;
                let raw = tag.trim();
                let is_closing = raw.starts_with('/');
                let name = raw
                    .trim_start_matches('/')
                    .trim_end_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "br" | "p"
                        | "div"
                        | "li"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "blockquote"
                        | "tr"
                        | "hr"
                ) {
                    normalized.push('\n');
                    if name == "li" && !is_closing {
                        normalized.push_str("• ");
                    }
                } else {
                    normalized.push(' ');
                }
            }
            _ if in_tag => tag.push(ch),
            _ => normalized.push(ch),
        }
    }
    let decoded = decode_html_entities(&normalized);
    let mut paragraphs = Vec::new();
    for line in decoded.lines() {
        let clean = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !clean.is_empty() {
            paragraphs.push(clean);
        }
    }
    paragraphs.join("\n\n")
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '&' {
            out.push(ch);
            continue;
        }
        let mut entity = String::new();
        let mut closed = false;
        while let Some(&next) = chars.peek() {
            if next == ';' {
                chars.next();
                closed = true;
                break;
            }
            if entity.len() >= 10 || next.is_whitespace() || next == '&' {
                break;
            }
            entity.push(next);
            chars.next();
        }
        if !closed {
            out.push('&');
            out.push_str(&entity);
            continue;
        }
        match entity.as_str() {
            "nbsp" => out.push(' '),
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            "mdash" => out.push('—'),
            "ndash" => out.push('–'),
            "hellip" => out.push('…'),
            "rsquo" => out.push('’'),
            "lsquo" => out.push('‘'),
            "rdquo" => out.push('”'),
            "ldquo" => out.push('“'),
            s if s.starts_with("#x") || s.starts_with("#X") => {
                if let Some(decoded) = u32::from_str_radix(&s[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                {
                    out.push(decoded);
                }
            }
            s if s.starts_with('#') => {
                if let Some(decoded) = s[1..].parse::<u32>().ok().and_then(char::from_u32) {
                    out.push(decoded);
                }
            }
            _ => {
                out.push('&');
                out.push_str(&entity);
                out.push(';');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rss_feed_with_itunes_extensions() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:itunes="urn:itunes:podcast">
  <channel>
    <title>Rustacean Station</title>
    <itunes:author>Rust Community</itunes:author>
    <description><![CDATA[<p>A community project for Rust.</p>]]></description>
    <itunes:image href="https://localhost/cover.jpg"/>
    <item>
      <title>Episode 1: Async Rust</title>
      <guid>ep-1</guid>
      <pubDate>Mon, 22 Dec 2025 14:30:00 +0000</pubDate>
      <itunes:duration>01:02:03</itunes:duration>
      <enclosure url="https://localhost/ep1.mp3" length="12345" type="audio/mpeg"/>
    </item>
    <item>
      <title>Episode 2: No Enclosure</title>
      <guid>ep-2</guid>
    </item>
    <item>
      <title>Episode 3: Short</title>
      <itunes:duration>1845</itunes:duration>
      <enclosure url="https://localhost/ep3.m4a" type="audio/mp4"/>
    </item>
  </channel>
</rss>"#;

        let feed = parse(xml).unwrap();
        assert_eq!(feed.title, "Rustacean Station");
        assert_eq!(feed.author, "Rust Community");
        assert_eq!(feed.description, "A community project for Rust.");
        assert_eq!(feed.artwork_url, "https://localhost/cover.jpg");
        assert_eq!(feed.episodes.len(), 2);

        assert_eq!(feed.episodes[0].guid, "ep-1");
        assert_eq!(feed.episodes[0].title, "Episode 1: Async Rust");
        assert_eq!(feed.episodes[0].published_at, "2025-12-22");
        assert!(feed.episodes[0].published_ts > 1_700_000_000);
        assert_eq!(feed.episodes[0].duration_secs, Some(3723));

        assert_eq!(feed.episodes[1].guid, "https://localhost/ep3.m4a");
        assert_eq!(feed.episodes[1].duration_secs, Some(1845));
    }

    #[test]
    fn parses_various_duration_formats() {
        assert_eq!(parse_duration("45"), Some(45));
        assert_eq!(parse_duration("12:34"), Some(754));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("12:34.6"), Some(755));
    }

    #[test]
    fn rejects_unrepresentable_durations_without_panicking() {
        for raw in ["18446744073709551615:00", "1:02:1e30", "NaN", "-1", "inf"] {
            assert_eq!(parse_duration(raw), None, "{raw}");
        }
    }
}
