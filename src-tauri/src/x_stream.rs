//! Range-aware proxy used by the in-app player for linked X/Instagram videos.
//!
//! WebView2 cannot reliably play X CDN URLs directly. The custom protocol keeps
//! those requests inside Burrow, validates the stored host on every request and
//! forwards small byte ranges so seeking does not download the whole video.

use std::io::Read;

use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, RANGE};
use rusqlite::{Connection, OptionalExtension};
use tauri::Manager;

use crate::commands::AppState;

const MAX_CHUNK: u64 = 8 * 1024 * 1024;
// HLS loaders need a complete fragment, rather than a partial MP4 range.
const MAX_VIMEO_FRAGMENT: u64 = 64 * 1024 * 1024;

fn transfer_limit(url: &str, adaptive_fragment: bool) -> u64 {
    if adaptive_fragment && crate::vimeo::is_media_url(url) {
        MAX_VIMEO_FRAGMENT
    } else {
        MAX_CHUNK
    }
}

pub fn handle(
    app: tauri::AppHandle,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    // convertFileSrc percent-encodes the supplied path as one component (for
    // example /%2Fvideo%2F42 on Windows), so decode before routing it.
    let asset_id = asset_id_from_path(request.uri().path());
    let Some(asset_id) = asset_id else {
        return text_response(tauri::http::StatusCode::BAD_REQUEST, "invalid video id");
    };

    let state = app.state::<AppState>();
    let vimeo_source = {
        let conn = state.conn.lock();
        conn.ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT a.source_url, COALESCE(a.remote_url, source.remote_url)
               FROM assets a LEFT JOIN assets source ON source.id=a.clip_source_asset_id
              WHERE a.id=?1 AND a.state='linked' AND a.kind='video'",
                    [asset_id],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<String>>(1)?,
                        ))
                    },
                )
                .ok()
            })
            .and_then(|(page, remote)| Some((page?, remote?)))
            .filter(|(page, _)| {
                reqwest::Url::parse(page)
                    .ok()
                    .is_some_and(|u| crate::vimeo::is_page(&u))
            })
    };
    if let Some((page, stored)) = vimeo_source {
        let path = urlencoding::decode(request.uri().path()).unwrap_or_default();
        let key = path
            .trim_matches('/')
            .strip_prefix("vimeo/")
            .and_then(|p| p.split_once('/'))
            .and_then(|(_, key)| (!key.is_empty()).then_some(key));
        return crate::vimeo::stream(
            asset_id,
            &page,
            &stored,
            key,
            request
                .headers()
                .get(tauri::http::header::RANGE)
                .and_then(|v| v.to_str().ok()),
            request.method() == tauri::http::Method::HEAD,
        )
        .unwrap_or_else(|e| text_response(tauri::http::StatusCode::BAD_GATEWAY, &e));
    }
    let (stored_remote_url, instagram_page) = {
        let Ok(conn) = state.conn.lock() else {
            return text_response(
                tauri::http::StatusCode::INTERNAL_SERVER_ERROR,
                "library is busy",
            );
        };
        (
            linked_remote_url(&conn, asset_id),
            linked_instagram_page(&conn, asset_id),
        )
    };
    let Some(stored_remote_url) = stored_remote_url else {
        return text_response(tauri::http::StatusCode::NOT_FOUND, "video is not linked");
    };
    // Quality overrides remain X-only. An Instagram reference cannot be used
    // to proxy an arbitrary URL supplied through the protocol path.
    let mut remote_url = if crate::xsync::is_x_media(&stored_remote_url) {
        quality_url_from_path(request.uri().path()).unwrap_or(stored_remote_url)
    } else if let Some(page) = &instagram_page {
        match crate::instagram::media_url(page, &stored_remote_url, false) {
            Ok(url) => url,
            Err(error) => {
                return text_response(tauri::http::StatusCode::BAD_GATEWAY, &error.to_string())
            }
        }
    } else {
        stored_remote_url
    };
    if !crate::xsync::is_x_media(&remote_url)
        && !(instagram_page.is_some() && crate::instagram::is_media_url(&remote_url))
    {
        return text_response(tauri::http::StatusCode::FORBIDDEN, "untrusted media host");
    }

    let requested_range = request
        .headers()
        .get(tauri::http::header::RANGE)
        .and_then(|value| value.to_str().ok());
    let head = request.method() == tauri::http::Method::HEAD;
    let mut result = fetch(&remote_url, requested_range, head);
    if result.is_err() {
        if let Some(page) = instagram_page {
            result = crate::instagram::media_url(&page, &remote_url, true)
                .map_err(|error| error.to_string())
                .and_then(|url| {
                    remote_url = url;
                    fetch(&remote_url, requested_range, head)
                });
        }
    }
    match result {
        Ok(response) => response,
        Err(message) => text_response(tauri::http::StatusCode::BAD_GATEWAY, &message),
    }
}

fn linked_instagram_page(conn: &Connection, asset_id: i64) -> Option<String> {
    let page: Option<String> = conn
        .query_row(
            "SELECT source_url FROM assets WHERE id = ?1 AND state = 'linked' AND kind = 'video'",
            [asset_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten();
    page.filter(|page| {
        reqwest::Url::parse(page)
            .ok()
            .is_some_and(|url| crate::instagram::canonical_url(&url).is_ok())
    })
}

fn linked_remote_url(conn: &Connection, asset_id: i64) -> Option<String> {
    conn.query_row(
        "SELECT COALESCE(a.clip_quality_url, a.remote_url, source.remote_url)
           FROM assets a
           LEFT JOIN assets source ON source.id = a.clip_source_asset_id
          WHERE a.id = ?1 AND a.state = 'linked' AND a.kind = 'video'
            AND COALESCE(a.clip_quality_url, a.remote_url, source.remote_url) IS NOT NULL",
        [asset_id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn asset_id_from_path(path: &str) -> Option<i64> {
    let decoded_path = urlencoding::decode(path.trim_matches('/')).ok()?;
    decoded_path
        .trim_matches('/')
        .strip_prefix("video/")
        .or_else(|| decoded_path.trim_matches('/').strip_prefix("vimeo/"))
        .and_then(|value| value.split('/').next())
        .and_then(|value| value.parse::<i64>().ok())
}

fn quality_url_from_path(path: &str) -> Option<String> {
    let decoded_path = urlencoding::decode(path.trim_matches('/')).ok()?;
    let encoded = decoded_path
        .trim_matches('/')
        .strip_prefix("video/")?
        .split_once('/')?
        .1;
    let url = urlencoding::decode(encoded).ok()?.into_owned();
    crate::xsync::is_x_media(&url).then_some(url)
}

pub(crate) fn fetch(
    url: &str,
    requested_range: Option<&str>,
    head: bool,
) -> std::result::Result<tauri::http::Response<Vec<u8>>, String> {
    fetch_inner(url, requested_range, head, false)
}

pub(crate) fn fetch_vimeo_resource(
    url: &str,
    requested_range: Option<&str>,
    head: bool,
) -> std::result::Result<tauri::http::Response<Vec<u8>>, String> {
    fetch_inner(url, requested_range, head, true)
}

fn fetch_inner(
    url: &str,
    requested_range: Option<&str>,
    head: bool,
    adaptive_fragment: bool,
) -> std::result::Result<tauri::http::Response<Vec<u8>>, String> {
    let trusted = |url: &str| {
        crate::xsync::is_x_media(url)
            || crate::instagram::is_media_url(url)
            || crate::vimeo::is_media_url(url)
    };
    if !trusted(url) {
        return Err("untrusted media host".into());
    }
    crate::link::check_fetchable(url)
        .map_err(|_| "video host is not publicly reachable".to_string())?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(format!("Mozilla/5.0 Burrow/{}", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5
                || !(crate::xsync::is_x_media(attempt.url().as_str())
                    || crate::instagram::is_media_url(attempt.url().as_str())
                    || crate::vimeo::is_media_url(attempt.url().as_str()))
                || crate::link::check_fetchable(attempt.url().as_str()).is_err()
            {
                attempt.error("untrusted video redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|error| error.to_string())?;
    let max_chunk = transfer_limit(url, adaptive_fragment);
    let range = bounded_range(requested_range, max_chunk);
    let mut request = if head {
        client.head(url)
    } else {
        client.get(url).header(RANGE, &range)
    };
    if crate::instagram::is_media_url(url) {
        request = request.header(reqwest::header::REFERER, "https://www.instagram.com/");
    }
    if crate::vimeo::is_media_url(url) {
        request = request.header(reqwest::header::REFERER, "https://player.vimeo.com/");
    }
    let mut upstream = request
        .send()
        .map_err(|_| "video request failed".to_string())?;

    if !upstream.status().is_success() {
        return Err(format!(
            "video host returned HTTP {}",
            upstream.status().as_u16()
        ));
    }

    let upstream_status = upstream.status();
    let content_type = upstream
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("video/mp4")
        .to_string();
    let upstream_range = upstream
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let upstream_length = upstream.content_length();
    let (start, end) = range_bounds(&range, max_chunk).unwrap_or((0, max_chunk - 1));
    if !head && start > 0 && upstream.status() == reqwest::StatusCode::OK {
        return Err("video host did not honor the seek range".into());
    }
    let max_body = end.saturating_sub(start).saturating_add(1).min(max_chunk);

    let mut body = Vec::new();
    if !head {
        upstream
            .by_ref()
            .take(max_body + 1)
            .read_to_end(&mut body)
            .map_err(|_| "video response could not be read".to_string())?;
        if body.len() as u64 > max_body {
            body.truncate(max_body as usize);
        }
    }

    let synthesized_range = if upstream_range.is_none()
        && upstream_status == reqwest::StatusCode::OK
        && !head
        && upstream_length.is_some_and(|length| length > body.len() as u64)
    {
        let total = upstream_length.unwrap_or(body.len() as u64);
        Some(format!(
            "bytes {start}-{}/{total}",
            start + body.len().saturating_sub(1) as u64
        ))
    } else {
        None
    };
    let content_range = upstream_range.or(synthesized_range);
    let status = if content_range.is_some() {
        tauri::http::StatusCode::PARTIAL_CONTENT
    } else {
        tauri::http::StatusCode::from_u16(upstream_status.as_u16())
            .unwrap_or(tauri::http::StatusCode::OK)
    };

    let response_length = if head {
        upstream_length.unwrap_or(0)
    } else {
        body.len() as u64
    };
    let mut builder = tauri::http::Response::builder()
        .status(status)
        .header(tauri::http::header::CONTENT_TYPE, content_type)
        .header(tauri::http::header::ACCEPT_RANGES, "bytes")
        .header(tauri::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(tauri::http::header::CACHE_CONTROL, "private, max-age=300")
        .header(
            tauri::http::header::CONTENT_LENGTH,
            response_length.to_string(),
        );
    if let Some(value) = content_range {
        builder = builder.header(tauri::http::header::CONTENT_RANGE, value);
    }
    builder.body(body).map_err(|error| error.to_string())
}

fn bounded_range(value: Option<&str>, max_chunk: u64) -> String {
    let Some(value) = value else {
        return format!("bytes=0-{}", max_chunk - 1);
    };
    let Some((start, end)) = range_bounds(value, max_chunk) else {
        return format!("bytes=0-{}", max_chunk - 1);
    };
    let end = end.min(start.saturating_add(max_chunk - 1));
    format!("bytes={start}-{end}")
}

fn range_bounds(value: &str, max_chunk: u64) -> Option<(u64, u64)> {
    let raw = value.strip_prefix("bytes=")?.split(',').next()?;
    let (start, end) = raw.split_once('-')?;
    let start = start.parse::<u64>().ok()?;
    let end = if end.is_empty() {
        start.saturating_add(max_chunk - 1)
    } else {
        end.parse::<u64>().ok()?
    };
    (end >= start).then_some((start, end))
}

/// The answer for a window other than Burrow's own.
pub(crate) fn refused() -> tauri::http::Response<Vec<u8>> {
    text_response(tauri::http::StatusCode::FORBIDDEN, "not available here")
}

fn text_response(status: tauri::http::StatusCode, message: &str) -> tauri::http::Response<Vec<u8>> {
    tauri::http::Response::builder()
        .status(status)
        .header(
            tauri::http::header::CONTENT_TYPE,
            "text/plain; charset=utf-8",
        )
        .header(tauri::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(message.as_bytes().to_vec())
        .expect("static response headers are valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_ended_ranges_are_bounded() {
        assert_eq!(
            bounded_range(Some("bytes=42-"), MAX_CHUNK),
            format!("bytes=42-{}", 42 + MAX_CHUNK - 1)
        );
    }

    #[test]
    fn huge_ranges_are_capped() {
        assert_eq!(
            bounded_range(Some("bytes=100-999999999"), MAX_CHUNK),
            format!("bytes=100-{}", 100 + MAX_CHUNK - 1)
        );
    }

    #[test]
    fn malformed_and_multi_ranges_are_safe() {
        assert_eq!(
            bounded_range(Some("nonsense"), MAX_CHUNK),
            format!("bytes=0-{}", MAX_CHUNK - 1)
        );
        assert_eq!(
            bounded_range(Some("bytes=10-20,30-40"), MAX_CHUNK),
            "bytes=10-20"
        );
    }

    #[test]
    fn adaptive_fragments_larger_than_an_mp4_chunk_are_not_cut_off() {
        let vimeo = transfer_limit("https://skyfire.vimeocdn.com/fragment.m4s", true);
        assert_eq!(
            bounded_range(Some("bytes=0-12582911"), vimeo),
            "bytes=0-12582911"
        );
        assert_eq!(bounded_range(None, vimeo), "bytes=0-67108863");
        assert_eq!(
            bounded_range(Some("bytes=20-999999999"), vimeo),
            "bytes=20-67108883"
        );
        assert_eq!(
            transfer_limit("https://skyfire.vimeocdn.com/movie.mp4", false),
            MAX_CHUNK
        );
        let x = transfer_limit("https://video.twimg.com/movie.mp4", true);
        assert_eq!(
            bounded_range(Some("bytes=0-12582911"), x),
            "bytes=0-8388607"
        );
    }

    #[test]
    fn tauri_encoded_paths_route_to_the_asset() {
        assert_eq!(asset_id_from_path("/%2Fvideo%2F42"), Some(42));
        assert_eq!(asset_id_from_path("/video%2F7"), Some(7));
        assert_eq!(asset_id_from_path("/video%2F7%2Fquality"), Some(7));
        assert_eq!(asset_id_from_path("/%2Fvideo%2Fnope"), None);
    }

    #[test]
    fn an_encoded_quality_url_is_read_but_untrusted_hosts_are_rejected() {
        assert_eq!(
            quality_url_from_path(
                "/%2Fvideo%2F7%2Fhttps%253A%252F%252Fvideo.twimg.com%252Flow.mp4"
            )
            .as_deref(),
            Some("https://video.twimg.com/low.mp4")
        );
        assert!(quality_url_from_path(
            "/%2Fvideo%2F7%2Fhttps%253A%252F%252Fexample.com%252Fevil.mp4"
        )
        .is_none());
    }

    #[test]
    fn a_virtual_clip_streams_its_saved_quality_without_owning_video_bytes() {
        let conn = crate::db::open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO assets
                (hash, kind, ext, mime, width, height, bytes, imported_at,
                 state, remote_url)
             VALUES (?1, 'video', 'mp4', 'video/mp4', 10, 10, 0, 1,
                     'linked', ?2)",
            rusqlite::params![
                "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
                "https://video.twimg.com/source.mp4"
            ],
        )
        .unwrap();
        let source_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO assets
                (hash, kind, ext, mime, width, height, bytes, imported_at,
                 state, clip_source_asset_id, clip_start_ms, clip_end_ms,
                 clip_quality_url)
             VALUES (?1, 'video', 'mp4', 'video/mp4', 10, 10, 0, 2,
                     'linked', ?2, 100, 900, ?3)",
            rusqlite::params![
                "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
                source_id,
                "https://video.twimg.com/selected.mp4"
            ],
        )
        .unwrap();
        let clip_id = conn.last_insert_rowid();
        assert_eq!(
            linked_remote_url(&conn, clip_id).as_deref(),
            Some("https://video.twimg.com/selected.mp4")
        );
    }
}
