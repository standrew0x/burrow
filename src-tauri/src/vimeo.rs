//! Vimeo single-video metadata, adaptive playlists and expiring media links.
use crate::{
    error::{Error, Result},
    link::Resolved,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Media {
    pub page: String,
    pub url: String,
    pub thumbnail: String,
    pub title: String,
}
type MediaCache = Mutex<HashMap<String, (Instant, Media)>>;
type ResourceCache = Mutex<HashMap<(i64, String), (Instant, String)>>;
static MEDIA: OnceLock<MediaCache> = OnceLock::new();
static RESOURCES: OnceLock<ResourceCache> = OnceLock::new();
const TTL: Duration = Duration::from_secs(15 * 60);

pub fn is_page(url: &reqwest::Url) -> bool {
    matches!(
        url.host_str(),
        Some("vimeo.com" | "www.vimeo.com" | "player.vimeo.com")
    )
}
pub fn canonical_url(url: &reqwest::Url) -> Result<String> {
    let invalid = || Error::Link("Paste a link to one public or unlisted Vimeo video.".into());
    if !is_page(url)
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(invalid());
    }
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let (id, path_hash) = match parts.as_slice() {
        [id] => (*id, None),
        [id, hash] if *id != "video" => (*id, Some(*hash)),
        ["video", id]
        | ["channels", _, id]
        | ["groups", _, "videos", id]
        | ["showcase", _, "video", id] => (*id, None),
        _ => return Err(invalid()),
    };
    if id.is_empty() || id.len() > 18 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let query_hash = url
        .query_pairs()
        .find(|(key, _)| key == "h")
        .map(|(_, v)| v.into_owned());
    let hash = path_hash.or(query_hash.as_deref());
    if let Some(hash) = hash {
        if !(6..=64).contains(&hash.len()) || !hash.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(invalid());
        }
        return Ok(format!("https://vimeo.com/{id}/{hash}"));
    }
    Ok(format!("https://vimeo.com/{id}"))
}
pub fn player_url(page: &str) -> Result<String> {
    let canonical = canonical_url(
        &reqwest::Url::parse(page).map_err(|_| Error::Link("Invalid Vimeo URL.".into()))?,
    )?;
    let tail = canonical
        .strip_prefix("https://vimeo.com/")
        .expect("canonical Vimeo");
    Ok(match tail.split_once('/') {
        Some((id, hash)) => format!("https://player.vimeo.com/video/{id}?h={hash}"),
        None => format!("https://player.vimeo.com/video/{tail}"),
    })
}
pub fn is_media_url(value: &str) -> bool {
    reqwest::Url::parse(value).ok().is_some_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.host_str().is_some_and(|host| {
                ["vimeocdn.com", "akamaized.net"]
                    .iter()
                    .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
            })
    })
}
pub fn is_hls(value: &str) -> bool {
    reqwest::Url::parse(value)
        .ok()
        .is_some_and(|url| url.path().ends_with(".m3u8"))
}
fn parse(page: &str, value: &Value) -> Result<Media> {
    let formats = value["formats"]
        .as_array()
        .ok_or_else(|| Error::Link("Vimeo did not provide a playable video.".into()))?;
    let mp4 = formats
        .iter()
        .filter(|f| {
            f["ext"] == "mp4"
                && f["vcodec"].as_str() != Some("none")
                && f["acodec"].as_str() != Some("none")
                && f["protocol"]
                    .as_str()
                    .is_some_and(|p| matches!(p, "http" | "https"))
                && f["url"].as_str().is_some_and(is_media_url)
        })
        .max_by_key(|f| f["height"].as_u64().unwrap_or(0));
    let url = mp4
        .and_then(|f| f["url"].as_str())
        .or_else(|| {
            formats
                .iter()
                .filter(|f| f["vcodec"].as_str() != Some("none"))
                .filter_map(|f| f["manifest_url"].as_str())
                .find(|v| is_media_url(v) && is_hls(v))
        })
        .ok_or_else(|| {
            Error::Link("Vimeo did not provide an accessible MP4 or adaptive stream.".into())
        })?;
    let thumbnail = value["thumbnail"]
        .as_str()
        .filter(|v| is_media_url(v))
        .ok_or_else(|| Error::Link("Vimeo did not provide a preview image.".into()))?;
    Ok(Media {
        page: page.into(),
        url: url.into(),
        thumbnail: thumbnail.into(),
        title: value["title"]
            .as_str()
            .unwrap_or("Vimeo video")
            .chars()
            .take(180)
            .collect(),
    })
}
pub fn extract(page: &str) -> Result<Media> {
    let canonical = canonical_url(
        &reqwest::Url::parse(page).map_err(|_| Error::Link("Invalid Vimeo source.".into()))?,
    )?;
    // Vimeo's public player works without transferring any browser login.
    let data = crate::media_extractor::json(&player_url(&canonical)?, "Vimeo")?;
    let media = parse(&canonical, &data)?;
    if let Ok(mut cache) = MEDIA.get_or_init(Default::default).lock() {
        cache.retain(|_, (t, _)| t.elapsed() < TTL);
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(canonical, (Instant::now(), media.clone()));
    }
    Ok(media)
}
pub fn resolve(url: &reqwest::Url) -> Result<Resolved> {
    let media = extract(url.as_str())?;
    let response = crate::link::client()?
        .get(&media.thumbnail)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| Error::Link("Vimeo's preview image could not be loaded.".into()))?;
    let mut thumbnail = Vec::new();
    response
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut thumbnail)
        .map_err(|_| Error::Link("Could not read Vimeo's preview.".into()))?;
    if thumbnail.is_empty() || thumbnail.len() > 32 * 1024 * 1024 {
        return Err(Error::Link("Vimeo returned an invalid preview.".into()));
    }
    Ok(Resolved {
        page_url: media.page,
        media_url: media.url,
        title: Some(media.title),
        posted_at: None,
        thumbnail,
        kind: crate::ingest::MediaKind::Video,
    })
}
pub fn media_url(page: &str, stored: &str, force: bool) -> Result<String> {
    let canonical = canonical_url(
        &reqwest::Url::parse(page).map_err(|_| Error::Link("Invalid Vimeo source.".into()))?,
    )?;
    if !is_media_url(stored) {
        return Err(Error::Link("Untrusted Vimeo media host.".into()));
    }
    if let Ok(cache) = MEDIA.get_or_init(Default::default).lock() {
        if let Some((time, media)) = cache.get(&canonical) {
            if time.elapsed() < TTL && (!force || media.url != stored) {
                return Ok(media.url.clone());
            }
        }
    }
    Ok(extract(&canonical)?.url)
}
fn remember_resource(asset: i64, url: &str) -> Result<String> {
    if !is_media_url(url) {
        return Err(Error::Link(
            "Vimeo playlist referenced an untrusted host.".into(),
        ));
    }
    let key = blake3::hash(url.as_bytes()).to_hex().to_string();
    let mut resources = RESOURCES
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| Error::Poisoned)?;
    resources.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(3 * 3600));
    if resources.len() >= 30_000 {
        return Err(Error::Link(
            "Too many active Vimeo stream resources. Reopen the video.".into(),
        ));
    }
    resources.insert((asset, key.clone()), (Instant::now(), url.into()));
    #[cfg(windows)]
    let origin = "http://burrowstream.localhost";
    #[cfg(not(windows))]
    let origin = "burrowstream://localhost";
    Ok(format!("{origin}/vimeo/{asset}/{key}"))
}
pub fn rewrite_playlist(asset: i64, base: &str, text: &str) -> Result<String> {
    let base =
        reqwest::Url::parse(base).map_err(|_| Error::Link("Invalid playlist base.".into()))?;
    let uri = regex::Regex::new(r#"URI="([^"]+)""#).expect("URI pattern");
    let mut output = String::with_capacity(text.len());
    for line in text.lines() {
        if line.starts_with('#') {
            let mut at = 0;
            for item in uri.captures_iter(line) {
                let full = item.get(0).expect("match");
                output.push_str(&line[at..full.start()]);
                let target = base
                    .join(&item[1])
                    .map_err(|_| Error::Link("Invalid Vimeo playlist resource.".into()))?;
                output.push_str(&format!(
                    "URI=\"{}\"",
                    remember_resource(asset, target.as_str())?
                ));
                at = full.end();
            }
            output.push_str(&line[at..]);
        } else if !line.trim().is_empty() {
            let url = base
                .join(line.trim())
                .map_err(|_| Error::Link("Invalid Vimeo segment.".into()))?;
            output.push_str(&remember_resource(asset, url.as_str())?);
        }
        output.push('\n');
    }
    Ok(output)
}
pub fn stream(
    asset: i64,
    page: &str,
    stored: &str,
    key: Option<&str>,
    range: Option<&str>,
    head: bool,
) -> std::result::Result<tauri::http::Response<Vec<u8>>, String> {
    let mut url = if let Some(key) = key {
        RESOURCES
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| "Vimeo stream is busy")?
            .get(&(asset, key.into()))
            .map(|(_, url)| url.clone())
            .ok_or("Reopen this Vimeo video to refresh its stream.")?
    } else {
        media_url(page, stored, false).map_err(|e| e.to_string())?
    };
    let fetch = if key.is_some() {
        crate::x_stream::fetch_vimeo_resource
    } else {
        crate::x_stream::fetch
    };
    let mut response = fetch(&url, range, head);
    if response.is_err() && key.is_none() {
        url = media_url(page, &url, true).map_err(|e| e.to_string())?;
        response = fetch(&url, range, head);
    }
    let mut response = response?;
    if response.body().starts_with(b"#EXTM3U") {
        let text =
            std::str::from_utf8(response.body()).map_err(|_| "Invalid Vimeo playlist encoding")?;
        let rewritten = rewrite_playlist(asset, &url, text)
            .map_err(|e| e.to_string())?
            .into_bytes();
        response.headers_mut().remove("content-range");
        response.headers_mut().insert(
            "content-type",
            "application/vnd.apple.mpegurl".parse().unwrap(),
        );
        response.headers_mut().insert(
            "content-length",
            rewritten.len().to_string().parse().unwrap(),
        );
        *response.status_mut() = tauri::http::StatusCode::OK;
        *response.body_mut() = rewritten;
    }
    Ok(response)
}
pub fn download_to(page: &str, stored: &str, dest: &Path) -> Result<u64> {
    let url = media_url(page, stored, true)?;
    if is_hls(&url) {
        crate::video::save_hls(&url, dest, None)
    } else {
        crate::link::download_to(&url, dest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn canonical_identity_preserves_unlisted_hash_but_removes_tracking() {
        for (raw, expected) in [
            (
                "https://vimeo.com/769881316?fl=pl&fe=sh",
                "https://vimeo.com/769881316",
            ),
            (
                "https://player.vimeo.com/video/123?h=ab12345678&autoplay=1",
                "https://vimeo.com/123/ab12345678",
            ),
            (
                "https://vimeo.com/123/ab12345678",
                "https://vimeo.com/123/ab12345678",
            ),
        ] {
            assert_eq!(
                canonical_url(&reqwest::Url::parse(raw).unwrap()).unwrap(),
                expected
            );
        }
        for raw in [
            "https://vimeo.com/channels/staffpicks",
            "https://vimeo.com.evil.test/123",
            "https://me@vimeo.com/123",
            "https://vimeo.com:444/123",
        ] {
            assert!(canonical_url(&reqwest::Url::parse(raw).unwrap()).is_err());
        }
    }
    #[test]
    fn adaptive_fallback_uses_the_master_with_audio_not_video_only() {
        let value = json!({"title":"A film","thumbnail":"https://i.vimeocdn.com/a.jpg","formats":[
            {"url":"https://skyfire.vimeocdn.com/720.m3u8","manifest_url":"https://skyfire.vimeocdn.com/master.m3u8","protocol":"m3u8_native","vcodec":"avc1","acodec":"none"}]});
        assert!(parse("https://vimeo.com/123", &value)
            .unwrap()
            .url
            .ends_with("master.m3u8"));
    }
    #[test]
    fn playlists_proxy_relative_segments_audio_maps_and_keys() {
        let out = rewrite_playlist(17,"https://skyfire.vimeocdn.com/one/master.m3u8",
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,URI=\"audio.m3u8\"\n#EXT-X-MAP:URI=\"init.mp4\"\nvideo/segment.m4s\n").unwrap();
        assert_eq!(out.matches("/vimeo/17/").count(), 3);
        assert!(!out.contains("skyfire"));
        assert!(rewrite_playlist(
            17,
            "https://skyfire.vimeocdn.com/a.m3u8",
            "#EXTM3U\nhttps://127.0.0.1/no\n"
        )
        .is_err());
        assert!(stream(
            999,
            "https://vimeo.com/123",
            "https://skyfire.vimeocdn.com/a.m3u8",
            Some("unknown"),
            None,
            false
        )
        .is_err());
    }

    #[test]
    #[ignore = "requires BURROW_VIMEO_LIVE_URL and BURROW_VIMEO_TEST_OUTPUT; uses only public video access"]
    fn public_video_stream_and_short_download() {
        let page = std::env::var("BURROW_VIMEO_LIVE_URL").expect("test video URL");
        let output = std::path::PathBuf::from(
            std::env::var_os("BURROW_VIMEO_TEST_OUTPUT").expect("test output path"),
        );
        let bundled = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../vendor/ffmpeg");
        crate::video::use_bundled_dir(bundled.clone());
        let media = extract(&page).expect("public metadata");
        assert!(!media.title.is_empty());
        let response =
            stream(-4242, &media.page, &media.url, None, None, false).expect("master proxy");
        let master = std::str::from_utf8(response.body()).expect("UTF8 playlist");
        assert!(master.starts_with("#EXTM3U"));
        assert!(master.contains("/vimeo/-4242/"));
        assert!(!master.contains("vimeocdn.com"));
        let variant = master
            .lines()
            .find(|line| !line.starts_with('#') && !line.is_empty())
            .unwrap();
        let key = variant.rsplit('/').next().unwrap();
        let response =
            stream(-4242, &media.page, &media.url, Some(key), None, false).expect("variant proxy");
        let playlist = std::str::from_utf8(response.body()).expect("variant UTF8");
        let segment = playlist
            .lines()
            .find(|line| !line.starts_with('#') && !line.is_empty())
            .unwrap();
        let response = stream(
            -4242,
            &media.page,
            &media.url,
            Some(segment.rsplit('/').next().unwrap()),
            Some("bytes=0-4095"),
            false,
        )
        .expect("segment proxy");
        assert!(!response.body().is_empty());
        assert!(response.body().len() <= 4096);
        crate::video::save_hls(&media.url, &output, Some(3)).expect("short adaptive download");
        let info = crate::video::probe(&output).unwrap().unwrap();
        assert!(info.duration_ms >= 2900 && info.duration_ms < 5000);
        assert!(
            info.width >= 1280,
            "download must choose a high resolution, not the first low quality variant"
        );
        let mut decode = std::process::Command::new(bundled.join("ffmpeg.exe"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            decode.creation_flags(0x0800_0000);
        }
        assert!(decode
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&output)
            .args(["-f", "null", "NUL"])
            .output()
            .unwrap()
            .status
            .success());
        println!(
            "Public Vimeo: {}; {}x{}; {} ms; short download decoded",
            media.title, info.width, info.height, info.duration_ms
        );
    }
}
