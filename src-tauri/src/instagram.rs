//! Public Instagram video links. Metadata extraction is isolated from the X
//! session, user yt-dlp configuration, plugins and browser cookie stores.
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

use crate::error::{Error, Result};

static MEDIA_CACHE: OnceLock<Mutex<HashMap<String, (Instant, InstagramMedia)>>> = OnceLock::new();
const CACHE_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug)]
pub struct InstagramMedia {
    pub page_url: String,
    pub media_url: String,
    pub thumbnail_url: String,
    pub title: String,
}

pub fn use_bundled_dir(dir: PathBuf) {
    crate::media_extractor::use_bundled_dir(dir);
}

pub fn is_instagram_page(url: &reqwest::Url) -> bool {
    matches!(
        url.host_str(),
        Some("instagram.com" | "www.instagram.com" | "m.instagram.com")
    )
}

/// A single post only: never hand arbitrary websites, profiles or playlists to
/// an external extractor. Discard share/tracking tokens before saving a link.
pub fn canonical_url(url: &reqwest::Url) -> Result<String> {
    if !is_instagram_page(url)
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(Error::Link(
            "Paste an Instagram Reel or video-post link.".into(),
        ));
    }
    let segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let (kind, code) = match segments.as_slice() {
        [kind @ ("reel" | "reels" | "p" | "tv"), code] => (*kind, *code),
        _ => {
            return Err(Error::Link(
                "Paste a link to one Instagram Reel or video post, not a profile or Story.".into(),
            ))
        }
    };
    if code.is_empty()
        || code.len() > 64
        || !code
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err(Error::Link("That Instagram post link is not valid.".into()));
    }
    let kind = if kind == "reels" { "reel" } else { kind };
    Ok(format!("https://www.instagram.com/{kind}/{code}/"))
}

pub fn is_media_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.host_str().is_some_and(|host| {
            ["cdninstagram.com", "fbcdn.net"]
                .iter()
                .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
        })
}

fn parse_media(page: &str, value: &Value) -> Result<InstagramMedia> {
    if let Some(entries) = value.get("entries").and_then(Value::as_array) {
        return entries
            .iter()
            .take(100)
            .find_map(|entry| parse_media(page, entry).ok())
            .ok_or_else(|| {
                Error::Link("That Instagram post has no publicly playable video.".into())
            });
    }
    let formats = value.get("formats").and_then(Value::as_array);
    // Prefer a progressive MP4 with its audio included, not Instagram's
    // higher-resolution DASH video-only tracks (which would play silently).
    let usable = |format: &&Value| {
        format.get("ext").and_then(Value::as_str) == Some("mp4")
            && format.get("vcodec").and_then(Value::as_str) != Some("none")
            && format.get("acodec").and_then(Value::as_str) != Some("none")
            && format
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(is_media_url)
            && !format
                .get("protocol")
                .and_then(Value::as_str)
                .is_some_and(|v| !matches!(v, "http" | "https"))
    };
    let selected = formats
        .and_then(|formats| {
            formats
                .iter()
                .filter(usable)
                .enumerate()
                .max_by_key(|(n, f)| (f.get("height").and_then(Value::as_u64).unwrap_or(0), *n))
                .map(|(_, f)| f)
        })
        .or_else(|| usable(&value).then_some(value))
        .ok_or_else(|| {
            Error::Link("Instagram did not provide a playable MP4 with audio for this post.".into())
        })?;
    let thumbnail = value
        .get("thumbnail")
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("thumbnails")
                .and_then(Value::as_array)?
                .iter()
                .rev()
                .filter_map(|item| item.get("url").and_then(Value::as_str))
                .find(|url| is_media_url(url))
        })
        .filter(|url| is_media_url(url))
        .ok_or_else(|| {
            Error::Link("Instagram did not provide a preview image for this video.".into())
        })?;
    let caption = value
        .get("description")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| value.get("title").and_then(Value::as_str))
        .unwrap_or("Instagram video");
    let title: String = caption
        .lines()
        .next()
        .unwrap_or(caption)
        .trim()
        .chars()
        .take(180)
        .collect();
    Ok(InstagramMedia {
        page_url: page.into(),
        media_url: selected["url"]
            .as_str()
            .expect("validated media URL")
            .into(),
        thumbnail_url: thumbnail.into(),
        title,
    })
}

pub fn extract(url: &reqwest::Url) -> Result<InstagramMedia> {
    let page = canonical_url(url)?;
    let media = parse_media(&page, &crate::media_extractor::json(&page, "Instagram")?)?;
    if let Ok(mut cache) = MEDIA_CACHE.get_or_init(Default::default).lock() {
        cache.retain(|_, (created, _)| created.elapsed() < CACHE_TTL);
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(page, (Instant::now(), media.clone()));
    }
    Ok(media)
}

pub fn resolve(url: &reqwest::Url) -> Result<crate::link::Resolved> {
    let media = extract(url)?;
    crate::link::check_fetchable(&media.thumbnail_url)?;
    let response = crate::link::client()?
        .get(&media.thumbnail_url)
        .header(reqwest::header::REFERER, "https://www.instagram.com/")
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| {
            Error::Link("Instagram's preview image could not be loaded. Try the link again.".into())
        })?;
    let mut thumbnail = Vec::new();
    response
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut thumbnail)
        .map_err(|_| Error::Link("Instagram's preview image could not be read.".into()))?;
    if thumbnail.is_empty() || thumbnail.len() > 32 * 1024 * 1024 {
        return Err(Error::Link(
            "Instagram returned an empty or oversized preview image.".into(),
        ));
    }
    Ok(crate::link::Resolved {
        page_url: media.page_url,
        media_url: media.media_url,
        kind: crate::ingest::MediaKind::Video,
        title: Some(media.title),
        posted_at: None,
        thumbnail,
    })
}

fn expires_soon(url: &str) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    reqwest::Url::parse(url).ok().is_some_and(|url| {
        url.query_pairs().any(|(key, value)| {
            key == "oe" && u64::from_str_radix(&value, 16).is_ok_and(|expiry| expiry <= now + 60)
        })
    })
}

/// Use the saved URL while valid. Refresh a signed link on expiry or after a
/// failed CDN request; one cached lookup serves subsequent byte-range requests.
pub fn media_url(page: &str, stored: &str, force: bool) -> Result<String> {
    let parsed = reqwest::Url::parse(page)
        .map_err(|_| Error::Link("Invalid Instagram source link.".into()))?;
    let canonical = canonical_url(&parsed)?;
    if !is_media_url(stored) {
        return Err(Error::Link("Untrusted Instagram media host.".into()));
    }
    if !force && !expires_soon(stored) {
        return Ok(stored.into());
    }
    if let Ok(cache) = MEDIA_CACHE.get_or_init(Default::default).lock() {
        if let Some((created, media)) = cache.get(&canonical) {
            if created.elapsed() < CACHE_TTL
                && !expires_soon(&media.media_url)
                && (!force || media.media_url != stored)
            {
                return Ok(media.media_url.clone());
            }
        }
    }
    Ok(extract(&parsed)?.media_url)
}

pub fn download_to(page: &str, stored: &str, dest: &Path) -> Result<u64> {
    let url = media_url(page, stored, false)?;
    crate::link::download_to(&url, dest).or_else(|_| {
        let refreshed = media_url(page, &url, true)?;
        crate::link::download_to(&refreshed, dest)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn copied_links_are_canonical_and_single_post_only() {
        let url = reqwest::Url::parse(
            "https://instagram.com/reels/Da26ehHhZkI/?utm_source=share&xtok=secret#part",
        )
        .unwrap();
        assert_eq!(
            canonical_url(&url).unwrap(),
            "https://www.instagram.com/reel/Da26ehHhZkI/"
        );
        for bad in [
            "https://instagram.com/user/",
            "https://instagram.com/stories/user/1/",
            "https://instagram.com.evil.test/reel/abc/",
            "https://user@instagram.com/reel/abc/",
            "https://instagram.com:444/reel/abc/",
            "file:///reel/abc/",
        ] {
            assert!(
                canonical_url(&reqwest::Url::parse(bad).unwrap()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn cdn_hosts_have_exact_boundaries_and_no_credentials() {
        assert!(is_media_url(
            "https://instagram.fiba2-1.fna.fbcdn.net/video.mp4"
        ));
        assert!(is_media_url("https://scontent.cdninstagram.com/post.jpg"));
        for bad in [
            "http://scontent.cdninstagram.com/v.mp4",
            "https://fbcdn.net.evil.test/v",
            "https://evilfbcdn.net/v",
            "https://user:pw@fbcdn.net/v",
            "https://127.0.0.1/v",
            "https://fbcdn.net:444/v",
        ] {
            assert!(!is_media_url(bad));
        }
    }

    #[test]
    fn progressive_video_is_preferred_to_silent_dash_and_audio_only() {
        let value = json!({"title":"A Reel", "description":"The caption\nmore", "thumbnail":"https://scontent.cdninstagram.com/p.jpg", "formats":[
            {"ext":"mp4","url":"https://video.fbcdn.net/720.mp4","height":720},
            {"ext":"mp4","url":"https://video.fbcdn.net/1080.mp4","height":1080},
            {"ext":"mp4","url":"https://video.fbcdn.net/silent.mp4","height":2160,"acodec":"none"},
            {"ext":"m4a","url":"https://video.fbcdn.net/audio.m4a","vcodec":"none"},
            {"ext":"mp4","url":"https://evil.test/huge.mp4","height":9999}
        ]});
        let media = parse_media("https://www.instagram.com/reel/abc/", &value).unwrap();
        assert_eq!(media.media_url, "https://video.fbcdn.net/1080.mp4");
        assert_eq!(media.title, "The caption");
    }

    #[test]
    fn mixed_carousel_uses_first_playable_video() {
        let value = json!({"entries":[{"title":"photo"}, {"title":"video", "thumbnail":"https://scontent.cdninstagram.com/p.jpg", "ext":"mp4", "url":"https://video.fbcdn.net/v.mp4"}]});
        assert!(parse_media("page", &value).is_ok());
        assert!(parse_media("page", &json!({"entries":[]})).is_err());
    }

    #[test]
    fn expired_links_and_failed_requests_reuse_one_refreshed_url() {
        let page = "https://www.instagram.com/reel/cache_test/";
        let fresh = "https://video.fbcdn.net/fresh.mp4?oe=FFFFFFFFFF";
        MEDIA_CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .insert(
                page.into(),
                (
                    Instant::now(),
                    InstagramMedia {
                        page_url: page.into(),
                        media_url: fresh.into(),
                        thumbnail_url: "https://scontent.cdninstagram.com/t.jpg".into(),
                        title: "Cached Reel".into(),
                    },
                ),
            );
        assert_eq!(
            media_url(page, "https://video.fbcdn.net/old.mp4?oe=1", false).unwrap(),
            fresh
        );
        assert_eq!(
            media_url(page, "https://video.fbcdn.net/old.mp4", true).unwrap(),
            fresh
        );
        assert!(media_url(page, "https://127.0.0.1/old.mp4", false).is_err());
    }

    #[test]
    fn expiry_and_error_messages_are_safe() {
        assert!(expires_soon("https://video.fbcdn.net/v.mp4?oe=00000001"));
        assert!(!expires_soon("https://video.fbcdn.net/v.mp4?oe=FFFFFFFFFF"));
        let error = crate::media_extractor::extractor_error(
            "Instagram",
            "login required for https://private.example/?token=secret",
        )
        .to_string();
        assert!(error.contains("public"));
        assert!(!error.contains("secret"));
    }

    #[test]
    #[ignore = "opt-in public Instagram metadata, playback and download smoke test"]
    fn live_public_reel_resolves_streams_and_downloads() {
        let url = std::env::var("BURROW_INSTAGRAM_TEST_URL").expect("set a public Reel URL");
        let resolved = crate::link::resolve(&url).unwrap();
        assert_eq!(resolved.kind, crate::ingest::MediaKind::Video);
        image::load_from_memory(&resolved.thumbnail).unwrap();
        let response =
            crate::x_stream::fetch(&resolved.media_url, Some("bytes=0-1023"), false).unwrap();
        assert_eq!(response.status(), 206);
        assert_eq!(response.body().len(), 1024);
        assert!(response.headers().contains_key("content-range"));
        let seeked =
            crate::x_stream::fetch(&resolved.media_url, Some("bytes=4096-5119"), false).unwrap();
        assert_eq!(seeked.status(), 206);
        assert_eq!(seeked.body().len(), 1024);
        assert!(seeked.headers()["content-range"]
            .to_str()
            .unwrap()
            .starts_with("bytes 4096-5119/"));
        let path =
            std::env::temp_dir().join(format!("burrow-instagram-smoke-{}.mp4", std::process::id()));
        let size = download_to(&resolved.page_url, &resolved.media_url, &path).unwrap();
        assert!(size > 1024);
        let probe = crate::video::probe(&path)
            .unwrap()
            .expect("download is a video");
        assert!(probe.width > 0 && probe.height > 0);
        assert!(
            probe.has_audio,
            "select a progressive encode with its audio"
        );
        std::fs::remove_file(&path).unwrap();
    }
}
