//! Reading the media list out of one Behance project.
//!
//! A project page carries its whole content as JSON in a
//! `beconfig-store_state` script. This module turns that JSON into an ordered
//! list of images and embeds, and those into references.
//!
//! Behance checks that visitors are using a browser, so the page is not read
//! with the link client. [`window`] opens it in a visible browser window.

use std::collections::HashSet;

use rusqlite::Connection;
use serde_json::Value;

use crate::error::{Error, Result};
use crate::ingest::{self, FailedImport, ImportReport, MediaKind, PendingLink};
use crate::store::Library;

#[cfg(desktop)]
pub mod window;

/// Narrowest rendition worth using as a preview. Tiles are 512px, so anything
/// above this is wasted transfer.
const PREVIEW_MIN_WIDTH: u64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Media {
    Image {
        /// The file the designer uploaded.
        original: String,
        /// The largest listed rendition, when `original` is inferred rather
        /// than listed. Image grids leave the upload out of their list.
        fallback: Option<String>,
        preview: String,
    },
    /// A player hosted elsewhere, as an ordinary page link.
    Embed { page: String },
}

#[derive(Debug, Clone)]
pub struct Item {
    /// The project page plus this item's id. Opens the project, and stays the
    /// same when the CDN address of the media changes.
    pub page_url: String,
    pub media: Media,
}

#[derive(Debug, Clone)]
pub struct Project {
    pub title: String,
    pub items: Vec<Item>,
    /// Media the project contains that Burrow has no way to keep, such as an
    /// interactive 3D embed. Listed so that it can be reported.
    pub unsupported: Vec<FailedImport>,
}

/// The numeric id in a project link, if this is one.
pub fn project_id(url: &reqwest::Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host_str()?, "behance.net" | "www.behance.net")
    {
        return None;
    }
    let mut segments = url.path_segments()?;
    if segments.next()? != "gallery" {
        return None;
    }
    let id = segments.next()?;
    (!id.is_empty() && id.len() <= 18 && id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.to_string())
}

/// The project link without tracking parameters.
///
/// Behance answers 404 when the title segment is missing, though it accepts
/// any title, so a bare id gets a stand-in.
pub fn page_url(url: &reqwest::Url) -> Option<String> {
    let id = project_id(url)?;
    let title = url
        .path_segments()?
        .nth(2)
        .filter(|title| !title.is_empty())
        .unwrap_or("project");
    Some(format!("https://www.behance.net/gallery/{id}/{title}"))
}

/// Whether Behance is holding the project back until the visitor signs in.
pub fn needs_login(state: &Value) -> bool {
    let project = &state["project"]["project"];
    project["matureAccess"]
        .as_str()
        .is_some_and(|a| a != "allowed")
        && project["modules"].as_array().is_none_or(|m| m.is_empty())
}

/// Reads the decoded project JSON.
pub fn parse_state(project: &reqwest::Url, state: &Value) -> Result<Project> {
    let id = project_id(project)
        .ok_or_else(|| Error::Link("Paste a link to one Behance project.".into()))?;
    let page = page_url(project).expect("checked project link");
    let data = &state["project"]["project"];
    // A page can hold other projects' data; never file those under this link.
    if text(&data["id"]).as_deref() != Some(id.as_str()) {
        return Err(Error::Link(
            "Behance did not show this project. It may be private or removed.".into(),
        ));
    }
    let title = text(&data["name"]).unwrap_or_else(|| "Behance project".into());

    let mut found: Vec<(String, Media)> = Vec::new();
    let mut unsupported = Vec::new();
    let mut skip = |reason: String| {
        unsupported.push(FailedImport {
            path: title.clone(),
            reason,
        })
    };
    let unreadable = || "Behance did not list a file for one of its images.".to_string();
    for (index, module) in data["modules"].as_array().into_iter().flatten().enumerate() {
        let module_id = text(&module["id"]).unwrap_or_else(|| format!("module-{index}"));
        match module["__typename"].as_str().unwrap_or_default() {
            "ImageModule" => match image(&module["imageSizes"]) {
                Some(media) => found.push((module_id, media)),
                None => skip(unreadable()),
            },
            "MediaCollectionModule" => {
                let components = module["components"].as_array().into_iter().flatten();
                for (position, component) in components.enumerate() {
                    let part = text(&component["id"]).unwrap_or_else(|| position.to_string());
                    match image(&component["imageSizes"]) {
                        Some(media) => found.push((format!("{module_id}-{part}"), media)),
                        None => skip(unreadable()),
                    }
                }
            }
            "VideoModule" => skip(
                "Burrow can’t save videos uploaded directly to Behance yet. Open the project to watch it."
                    .into(),
            ),
            "EmbedModule" => {
                let frame = ["originalEmbed", "fluidEmbed"]
                    .iter()
                    .find_map(|key| module[*key].as_str().and_then(iframe_source));
                let host = frame.as_ref().and_then(|url| url.host_str().map(str::to_string));
                match frame.and_then(embed) {
                    Some(media) => found.push((module_id, media)),
                    None => skip(format!(
                        "Burrow can’t save the embed from {}. Open the project to see it.",
                        host.as_deref().unwrap_or("another site")
                    )),
                }
            }
            // Text and layout, which hold no media.
            _ => {}
        }
    }

    let mut seen = HashSet::new();
    found.retain(|(id, _)| seen.insert(id.clone()));
    if found.is_empty() {
        return Err(Error::Link(if needs_login(state) {
            "This Behance project is marked as mature and needs a Behance login.".into()
        } else if let Some(first) = unsupported.first() {
            first.reason.clone()
        } else {
            "This Behance project has no images or videos to save.".into()
        }));
    }

    let items = found
        .into_iter()
        .map(|(id, media)| Item {
            page_url: format!("{page}#{id}"),
            media,
        })
        .collect();
    Ok(Project {
        title,
        items,
        unsupported,
    })
}

/// A string or number field as trimmed text; `None` when blank.
fn text(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// Whether a URL is an image on Behance's own CDN.
pub fn is_image_url(value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.port().is_none()
            && url.host_str().is_some_and(|h| h.ends_with(".behance.net"))
    })
}

/// Picks the full-size and preview renditions out of Behance's list.
fn image(sizes: &Value) -> Option<Media> {
    let listed: Vec<(&str, u64)> = sizes["allAvailable"]
        .as_array()
        .into_iter()
        .flatten()
        .chain([&sizes["size_disp"]])
        .filter_map(|size| Some((size["url"].as_str()?, size["width"].as_u64().unwrap_or(0))))
        .filter(|(url, _)| is_image_url(url))
        // Re-encodes of the same picture, and frozen frames of animated ones.
        .filter(|(url, _)| {
            rendition(url).is_some_and(|name| !name.ends_with("_webp") && !name.ends_with("_still"))
        })
        .collect();

    let largest = listed.iter().max_by_key(|(_, width)| *width)?.0;
    let source = listed
        .iter()
        .find(|(url, _)| rendition(url) == Some("source"));
    let (original, fallback) = match source {
        Some((url, _)) => (url.to_string(), None),
        None => (
            largest.replacen(&format!("/{}/", rendition(largest)?), "/source/", 1),
            Some(largest.to_string()),
        ),
    };
    let preview = listed
        .iter()
        .filter(|(_, width)| *width >= PREVIEW_MIN_WIDTH)
        .min_by_key(|(_, width)| *width)
        .map_or(largest, |(url, _)| url);
    Some(Media::Image {
        original,
        fallback,
        preview: preview.to_string(),
    })
}

/// The size name in `.../project_modules/<size>/<file>`.
fn rendition(url: &str) -> Option<&str> {
    url.rsplit('/').nth(1)
}

/// The `src` of the first iframe in an embed snippet.
fn iframe_source(html: &str) -> Option<reqwest::Url> {
    let (_, rest) = html.split_once("src=")?;
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let (source, _) = rest[1..].split_once(quote)?;
    let source = source.replace("&amp;", "&");
    let source = match source.strip_prefix("//") {
        Some(rest) => format!("https://{rest}"),
        None => source,
    };
    reqwest::Url::parse(&source)
        .ok()
        .filter(|url| url.scheme() == "https")
}

/// Turns a known player into the page it plays, which the ordinary link
/// importers already understand.
fn embed(url: reqwest::Url) -> Option<Media> {
    match url.host_str()? {
        "player.vimeo.com" => Some(Media::Embed {
            page: crate::vimeo::canonical_url(&url).ok()?,
        }),
        "www.youtube.com" | "youtube.com" | "www.youtube-nocookie.com" => {
            let id = url.path().strip_prefix("/embed/")?;
            (!id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
            .then(|| Media::Embed {
                page: format!("https://www.youtube.com/watch?v={id}"),
            })
        }
        _ => None,
    }
}

/// Whether an asset was saved from a Behance project's own images.
pub fn is_project_image(kind: MediaKind, source_url: Option<&str>) -> bool {
    kind == MediaKind::Image
        && source_url
            .and_then(|url| reqwest::Url::parse(url).ok())
            .is_some_and(|url| project_id(&url).is_some())
}

/// Fetches a preview for everything in the project.
///
/// One item failing does not lose the others; it is reported beside them.
pub fn pending_links(project: Project) -> Result<(Vec<PendingLink>, Vec<FailedImport>)> {
    let http = crate::link::client()?;
    let fetched: Vec<Result<PendingLink>> = project
        .items
        .into_iter()
        .filter_map(|item| pending_link(&http, item).transpose())
        .collect();

    let total = fetched.len();
    let mut links = Vec::new();
    let mut failed = project.unsupported;
    for (index, result) in fetched.into_iter().enumerate() {
        let title = item_title(&project.title, index, total);
        match result {
            Ok(link) => links.push(PendingLink {
                title: Some(title),
                ..link
            }),
            Err(e) => failed.push(FailedImport {
                path: title,
                reason: e.to_string(),
            }),
        }
    }
    // The library shows the newest reference first, so saving the project from
    // its end makes it read from its beginning.
    links.reverse();
    Ok((links, failed))
}

/// Zero-padded, so that sorting by name keeps the project's order.
fn item_title(project: &str, index: usize, total: usize) -> String {
    if total == 1 {
        return project.to_string();
    }
    let digits = total.to_string().len().max(2);
    format!("{project} {:0digits$}", index + 1)
}

/// `None` for an image that is one flat colour. Designers space out a project
/// page with blank strips, which are layout rather than media.
fn pending_link(http: &reqwest::blocking::Client, item: Item) -> Result<Option<PendingLink>> {
    let (page_url, media_url, kind, thumbnail) = match item.media {
        Media::Image {
            original,
            fallback,
            preview,
        } => {
            let thumbnail = crate::link::get_capped(http, &preview, crate::link::MAX_IMAGE_BYTES)?;
            let image = crate::image_ops::decode(std::path::Path::new(&preview), &thumbnail)?;
            if is_blank(&image) {
                return Ok(None);
            }
            let media_url = match fallback {
                Some(listed) if !exists(http, &original) => listed,
                _ => original,
            };
            (item.page_url, media_url, MediaKind::Image, thumbnail)
        }
        Media::Embed { page } => {
            let resolved = crate::link::resolve(&page)?;
            (
                resolved.page_url,
                resolved.media_url,
                resolved.kind,
                resolved.thumbnail,
            )
        }
    };
    Ok(Some(PendingLink {
        page_url,
        media_url,
        kind,
        title: None,
        posted_at: None,
        x_bookmark_sort_index: None,
        video_variants_json: None,
        thumbnail,
    }))
}

/// Replaces a project's image previews with the full-size files.
///
/// Other links stay online until asked for, but a linked image can only ever
/// show its preview, and seeing the work properly is why a project is saved.
/// Videos stream in full, so they are left as links.
pub fn save_originals(
    lib: &Library,
    conn: &mut Connection,
    report: &mut ImportReport,
    fetch: impl FnMut(&str, &std::path::Path) -> Result<u64>,
) -> Result<()> {
    let mut ids: Vec<i64> = Vec::new();
    for asset in &report.imported {
        if is_project_image(asset.kind, asset.source_url.as_deref()) {
            ids.push(asset.id);
        }
    }
    // Images whose download failed last time. Local ones are skipped below.
    for id in &report.reused_asset_ids {
        if let Some(asset) = ingest::asset_by_id(lib, conn, *id)? {
            if is_project_image(asset.kind, asset.source_url.as_deref()) {
                ids.push(asset.id);
            }
        }
    }

    let saved = ingest::download_assets(lib, conn, &ids, fetch, |_, _, _| {})?;
    for row in saved.downloaded {
        if let Some(asset) = report.imported.iter_mut().find(|a| a.id == row.id) {
            *asset = row;
        }
    }
    // The same picture was already in the library, so the link is gone.
    for (link, keeper) in saved.merged {
        let before = report.imported.len();
        report.imported.retain(|asset| asset.id != link);
        report.reused_asset_ids.retain(|id| *id != link);
        report.duplicates += before - report.imported.len();
        let known = report.imported.iter().any(|asset| asset.id == keeper)
            || report.reused_asset_ids.contains(&keeper);
        if !known {
            report.reused_asset_ids.push(keeper);
        }
    }
    report
        .failed
        .extend(saved.failed.into_iter().map(|failure| FailedImport {
            path: "Full-size image".into(),
            reason: format!(
                "Only a preview was saved. Select it and choose Download to try again. ({})",
                failure.reason
            ),
        }));
    Ok(())
}

fn exists(http: &reqwest::blocking::Client, url: &str) -> bool {
    http.head(url)
        .send()
        .is_ok_and(|response| response.status().is_success())
}

/// JPEG noise moves a flat colour by a step or two, so allow a little.
fn is_blank(image: &image::DynamicImage) -> bool {
    let pixels = image.to_rgba8();
    let Some(first) = pixels.pixels().next().copied() else {
        return true;
    };
    pixels
        .pixels()
        .all(|p| p.0.iter().zip(first.0).all(|(a, b)| a.abs_diff(b) <= 3))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CDN: &str = "https://mir-s3-cdn-cf.behance.net/project_modules";

    fn link() -> reqwest::Url {
        reqwest::Url::parse("https://www.behance.net/gallery/123/A-Project?tracking_source=x")
            .unwrap()
    }

    fn state(modules: Value) -> Value {
        json!({"project": {"project": {"id": 123, "name": " Drone ", "modules": modules}}})
    }

    #[test]
    fn only_single_project_links_are_recognised() {
        assert_eq!(
            page_url(&link()).as_deref(),
            Some("https://www.behance.net/gallery/123/A-Project")
        );
        let bare = reqwest::Url::parse("https://behance.net/gallery/123/").unwrap();
        assert_eq!(
            page_url(&bare).as_deref(),
            Some("https://www.behance.net/gallery/123/project")
        );
        for other in [
            "https://www.behance.net/someone",
            "https://www.behance.net/gallery/abc/Title",
            "https://www.behance.net/collection/123/Title",
            "https://behance.net.evil.example/gallery/123",
            "https://example.com/gallery/123",
        ] {
            assert_eq!(project_id(&reqwest::Url::parse(other).unwrap()), None);
        }
    }

    #[test]
    fn every_kind_of_media_is_listed_in_page_order() {
        let size = |name: &str, file: &str, width: u32| json!({"url": format!("{CDN}/{name}/{file}"), "width": width});
        let project = parse_state(
            &link(),
            &state(json!([
                {"__typename": "ImageModule", "id": 1, "imageSizes": {
                    "size_disp": size("disp", "a.jpg", 600),
                    "size_1400": {"width": 1400, "height": 127},
                    "allAvailable": [
                        size("source", "a.jpg", 2200),
                        size("max_316", "a.jpg", 438),
                        size("disp_webp", "a.jpg", 600)]}},
                {"__typename": "TextModule", "id": 2, "text": "<p>Words</p>"},
                // Image grids do not list the upload, only renditions of it.
                {"__typename": "MediaCollectionModule", "id": 3, "components": [
                    {"id": 7, "imageSizes": {
                        "size_disp": {"url": format!("{CDN}/disp/b.png")},
                        "allAvailable": [
                            size("max_632", "b.png", 1124),
                            size("1400", "b.png", 1400),
                            size("max_3840_webp", "b.png", 3840),
                            size("max_1200_still", "b.png", 1200)]}}]},
                {"__typename": "VideoModule", "id": 4,
                 "embed": "<iframe src=\"https://www-ccv.adobe.io/v1/player/ccv/abc/embed\"></iframe>"},
                {"__typename": "EmbedModule", "id": 5,
                 "originalEmbed": "<iframe src=\"https://player.vimeo.com/video/97189640?badge=0&amp;loop=1\"></iframe>"},
                {"__typename": "EmbedModule", "id": 6,
                 "fluidEmbed": "<iframe src='//www.youtube.com/embed/a-B_1?rel=0'></iframe>"},
                {"__typename": "EmbedModule", "id": 9,
                 "originalEmbed": "<iframe src=\"https://sketchfab.com/models/1/embed\"></iframe>"}
            ])),
        )
        .unwrap();

        assert_eq!(project.title, "Drone");
        let reasons: Vec<_> = project.unsupported.iter().map(|u| &u.reason).collect();
        assert_eq!(reasons.len(), 2);
        assert!(reasons[0].contains("uploaded directly to Behance"));
        assert!(reasons[1].contains("sketchfab.com"));
        let media: Vec<_> = project.items.iter().map(|i| i.media.clone()).collect();
        assert_eq!(
            media,
            [
                Media::Image {
                    original: format!("{CDN}/source/a.jpg"),
                    fallback: None,
                    preview: format!("{CDN}/disp/a.jpg"),
                },
                Media::Image {
                    original: format!("{CDN}/source/b.png"),
                    fallback: Some(format!("{CDN}/1400/b.png")),
                    preview: format!("{CDN}/max_632/b.png"),
                },
                Media::Embed {
                    page: "https://vimeo.com/97189640".into()
                },
                Media::Embed {
                    page: "https://www.youtube.com/watch?v=a-B_1".into()
                },
            ]
        );
        assert_eq!(item_title(&project.title, 0, 4), "Drone 01");
        assert_eq!(item_title(&project.title, 41, 120), "Drone 042");
        assert_eq!(item_title(&project.title, 0, 1), "Drone");
        assert_eq!(
            project.items[1].page_url,
            "https://www.behance.net/gallery/123/A-Project#3-7"
        );
        assert!(is_project_image(
            MediaKind::Image,
            Some(&project.items[1].page_url)
        ));
    }

    #[test]
    fn a_page_without_this_projects_media_is_an_error() {
        let one = |url: &str| {
            json!([{"__typename": "ImageModule", "id": 1, "imageSizes":
                {"allAvailable": [{"url": url, "width": 900}]}}])
        };
        let good = one(&format!("{CDN}/source/a.jpg"));
        let project = parse_state(&link(), &state(good.clone())).unwrap();
        assert_eq!(project.items.len(), 1);

        let mut other = state(good);
        other["project"]["project"]["id"] = json!(456);
        assert!(parse_state(&link(), &other).is_err());
        assert!(parse_state(&link(), &json!({})).is_err());
        // An image somewhere other than Behance's CDN is not trusted.
        assert!(parse_state(&link(), &state(one("https://evil.example/source/a.jpg"))).is_err());

        let mut mature = state(json!([]));
        assert!(!needs_login(&mature));
        mature["project"]["project"]["matureAccess"] = json!("logged-out");
        assert!(needs_login(&mature));
    }

    #[test]
    fn only_flat_images_count_as_blank() {
        let mut image = image::RgbImage::from_pixel(40, 4, image::Rgb([254, 255, 255]));
        image.put_pixel(3, 1, image::Rgb([255, 254, 255]));
        assert!(is_blank(&image.clone().into()));
        image.put_pixel(30, 2, image::Rgb([200, 200, 200]));
        assert!(!is_blank(&image.into()));
    }
}
