//! Human-readable filesystem view of downloaded X videos.
//!
//! Burrow's blob tree is deliberately content-addressed. Replacing it with
//! human filenames would weaken deduplication and make renames dangerous, so
//! this module creates hard links instead: two useful paths, one set of bytes.

use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};

use crate::error::{Error, Result};
use crate::store::Library;

const ROOT: &str = "X Downloads";

#[derive(Debug)]
struct XVideo {
    id: i64,
    hash: String,
    ext: String,
    original_name: Option<String>,
    source_url: String,
    posted_at: Option<String>,
}

pub fn root(lib: &Library) -> PathBuf {
    lib.root().join(ROOT).join("Videos")
}

/// Adds any downloaded X videos that predate the organised view.
pub fn organize_existing(lib: &Library, conn: &Connection) -> Result<usize> {
    std::fs::create_dir_all(root(lib)).map_err(|error| Error::io(root(lib), error))?;
    date_undated_posts(conn)?;
    let mut statement = conn.prepare(
        "SELECT id, hash, ext, original_name, source_url, posted_at
           FROM assets
          WHERE state = 'local' AND kind = 'video'
            AND source_url IS NOT NULL
            AND (source_url LIKE 'https://x.com/%/status/%'
                 OR source_url LIKE 'https://twitter.com/%/status/%')",
    )?;
    let videos = statement
        .query_map([], |row| {
            Ok(XVideo {
                id: row.get(0)?,
                hash: row.get(1)?,
                ext: row.get(2)?,
                original_name: row.get(3)?,
                source_url: row.get(4)?,
                posted_at: row.get(5)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let mut created = 0;
    for video in videos {
        // One video that is open in another program must not stop the rest. It
        // stays where it is and is tried again next time.
        match organize_video(lib, conn, &video) {
            Ok(true) => created += 1,
            Ok(false) => {}
            Err(error) => eprintln!("could not organise X video {}: {error}", video.id),
        }
    }
    remove_empty_directories(&root(lib));
    Ok(created)
}

pub fn organize_asset(lib: &Library, conn: &Connection, asset_id: i64) -> Result<bool> {
    let video = conn
        .query_row(
            "SELECT id, hash, ext, original_name, source_url, posted_at
               FROM assets
              WHERE id = ?1 AND state = 'local' AND kind = 'video'
                AND source_url IS NOT NULL
                AND (source_url LIKE 'https://x.com/%/status/%'
                     OR source_url LIKE 'https://twitter.com/%/status/%')",
            [asset_id],
            |row| {
                Ok(XVideo {
                    id: row.get(0)?,
                    hash: row.get(1)?,
                    ext: row.get(2)?,
                    original_name: row.get(3)?,
                    source_url: row.get(4)?,
                    posted_at: row.get(5)?,
                })
            },
        )
        .optional()?;
    match video {
        Some(video) => organize_video(lib, conn, &video),
        None => Ok(false),
    }
}

fn organize_video(lib: &Library, conn: &Connection, video: &XVideo) -> Result<bool> {
    let source = lib.blob_path(&video.hash, &video.ext);
    if !source.is_file() {
        return Ok(false);
    }
    let previous: Option<String> = conn
        .query_row(
            "SELECT relative_path FROM x_download_paths WHERE asset_id=?1",
            [video.id],
            |row| row.get(0),
        )
        .optional()?;
    let previous_file = previous
        .as_deref()
        .and_then(|relative| resolve_stored_path(lib, relative))
        .filter(|path| path.is_file());

    let wanted = relative_path(video);
    for ordinal in 1..=10_000 {
        let relative = numbered(&wanted, ordinal);
        let stored = relative.to_string_lossy().into_owned();
        let destination = lib.root().join(&relative);
        let settled = previous.as_deref() == Some(stored.as_str());
        if settled && destination.is_file() {
            return Ok(false);
        }
        if !settled {
            let held: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM x_download_paths WHERE relative_path=?1)",
                [&stored],
                |row| row.get(0),
            )?;
            // An unregistered file is only taken for this video when it is the
            // same size and the video has no other readable name.
            let ours = previous_file.is_none() && same_size(&source, &destination);
            if held || (destination.exists() && !ours) {
                continue;
            }
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;
        }
        let mut created = false;
        if !destination.exists() {
            // Moving the existing file, rather than linking a new one and
            // deleting the old, means nothing is lost if this stops halfway.
            match &previous_file {
                Some(old) => std::fs::rename(old, &destination),
                None => std::fs::hard_link(&source, &destination),
            }
            .map_err(|error| Error::io(&destination, error))?;
            created = previous_file.is_none();
        }
        conn.execute(
            "INSERT INTO x_download_paths(asset_id, relative_path) VALUES (?1, ?2)
             ON CONFLICT(asset_id) DO UPDATE SET relative_path = excluded.relative_path",
            rusqlite::params![video.id, stored],
        )?;
        return Ok(created);
    }
    Err(Error::Media(
        "Too many downloaded videos have the same name.".into(),
    ))
}

fn same_size(left: &Path, right: &Path) -> bool {
    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => right.is_file() && left.len() == right.len(),
        _ => false,
    }
}

/// `name.mp4`, then `name (2).mp4`, for videos that share a post title.
fn numbered(path: &Path, ordinal: u32) -> PathBuf {
    if ordinal < 2 {
        return path.to_path_buf();
    }
    let part = |value: Option<&std::ffi::OsStr>| {
        value
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    path.with_file_name(format!(
        "{} ({ordinal}).{}",
        part(path.file_stem()),
        part(path.extension())
    ))
}

/// Fills in missing post dates, which X post links carry in their post number.
fn date_undated_posts(conn: &Connection) -> Result<()> {
    let undated = conn
        .prepare(
            "SELECT id, source_url FROM assets
              WHERE (posted_at IS NULL OR posted_at = '')
                AND (source_url LIKE 'https://x.com/%/status/%'
                     OR source_url LIKE 'https://twitter.com/%/status/%')",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<std::result::Result<Vec<(i64, String)>, _>>()?;
    for (id, url) in undated {
        if let Some(date) = post_date(&x_identity(&url).1) {
            conn.execute(
                "UPDATE assets SET posted_at = ?1 WHERE id = ?2",
                rusqlite::params![date, id],
            )?;
        }
    }
    Ok(())
}

/// When an X post was made, read from its number. Posts from before November
/// 2010 were numbered in sequence, so theirs says nothing about the date.
pub fn post_date(post_id: &str) -> Option<String> {
    const FIRST_DATED_ID: u64 = 29_700_859_247;
    const X_EPOCH_MS: u64 = 1_288_834_974_657;
    let id: u64 = post_id.parse().ok()?;
    if id < FIRST_DATED_ID {
        return None;
    }
    crate::xsync::date_from_millis(i64::try_from((id >> 22) + X_EPOCH_MS).ok()?)
}

fn remove_empty_directories(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            remove_empty_directories(&path);
        }
    }
    if directory.file_name().is_some_and(|name| name != "Videos") {
        let _ = std::fs::remove_dir(directory);
    }
}

fn relative_path(video: &XVideo) -> PathBuf {
    let (handle, post_id) = x_identity(&video.source_url);
    let extension = safe_extension(&video.ext);
    let fallback = format!("{post_id}.{extension}");
    let name = safe_filename(
        video.original_name.as_deref().unwrap_or(&fallback),
        &extension,
    );
    let videos = PathBuf::from(ROOT).join("Videos");
    match folder_date(video.posted_at.as_deref()) {
        Some((year, month)) => videos.join(year).join(month),
        None => videos.join("No post date"),
    }
    .join(format!("@{handle}"))
    .join(name)
}

/// `("2026", "09 September")`. The number comes first so months sort in order.
fn folder_date(posted_at: Option<&str>) -> Option<(String, String)> {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let date = posted_at?.as_bytes();
    if date.len() >= 7
        && date[0..4].iter().all(u8::is_ascii_digit)
        && date[4] == b'-'
        && date[5..7].iter().all(u8::is_ascii_digit)
    {
        let number = usize::from(date[5] - b'0') * 10 + usize::from(date[6] - b'0');
        let name = MONTHS.get(number.checked_sub(1)?)?;
        Some((
            String::from_utf8_lossy(&date[0..4]).into_owned(),
            format!("{number:02} {name}"),
        ))
    } else {
        None
    }
}

fn x_identity(url: &str) -> (String, String) {
    let segments: Vec<&str> = url
        .split(['/', '?', '#'])
        .filter(|part| !part.is_empty())
        .collect();
    let status = segments.iter().position(|part| *part == "status");
    let handle = status
        .and_then(|index| index.checked_sub(1))
        .and_then(|index| segments.get(index))
        .map(|value| safe_component(value, 24))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let post_id = status
        .and_then(|index| segments.get(index + 1))
        .map(|value| {
            value
                .chars()
                .filter(char::is_ascii_digit)
                .take(32)
                .collect()
        })
        .filter(|value: &String| !value.is_empty())
        .unwrap_or_else(|| "post".to_string());
    (handle, post_id)
}

fn safe_extension(extension: &str) -> String {
    let value: String = extension
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    if value.is_empty() {
        "mp4".to_string()
    } else {
        value.to_ascii_lowercase()
    }
}

fn safe_filename(name: &str, extension: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".to_string());
    let stem = safe_component(&stem, 150);
    format!(
        "{}.{}",
        if stem.is_empty() { "video" } else { &stem },
        extension
    )
}

fn safe_component(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .take(limit)
        .collect::<String>()
        .trim()
        .trim_end_matches([' ', '.'])
        .to_string()
}

/// The file to show in Explorer for a reference: the user's own original, the
/// readable name in the X video folders, or Burrow's stored copy.
pub fn saved_file(lib: &Library, conn: &Connection, asset_id: i64) -> Result<PathBuf> {
    let missing = || Error::Media("That item is no longer in the library.".into());
    let mut asset = crate::ingest::asset_by_id(lib, conn, asset_id)?.ok_or_else(missing)?;
    // A virtual clip has no file of its own; its source video might.
    if let Some(source) = asset.clip_source_asset_id {
        asset = crate::ingest::asset_by_id(lib, conn, source)?.ok_or_else(missing)?;
    }
    if asset.state == crate::ingest::AssetState::Linked {
        return Err(Error::Media(
            "This is an online link, so there is no saved file to show. Download it first.".into(),
        ));
    }
    if asset.local_path.is_none() {
        // Burrow's stored copies are named by code, so prefer the readable name
        // that X videos and saved frames also have.
        let readable = conn
            .prepare(
                "SELECT relative_path FROM x_download_paths WHERE asset_id=?1
                 UNION ALL
                 SELECT relative_path FROM video_snapshots WHERE asset_id=?1",
            )?
            .query_map([asset.id], |row| row.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        if let Some(path) = readable
            .iter()
            .filter_map(|relative| resolve_stored_path(lib, relative))
            .find(|path| path.is_file())
        {
            return Ok(path);
        }
    }
    let path = PathBuf::from(&asset.blob_path);
    if !path.is_file() {
        return Err(Error::Media(
            "The saved file can’t be found. Connect its drive or locate the file.".into(),
        ));
    }
    Ok(path)
}

/// Resolves a stored relative path without permitting it to leave the library.
pub fn resolve_stored_path(lib: &Library, relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return None;
    }
    Some(lib.root().join(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> (Library, Connection, PathBuf) {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "burrow-x-library-{}-{name}-{nonce}",
            std::process::id()
        ));
        let library = Library::open(&directory).unwrap();
        let connection = crate::db::open(&library.db_path()).unwrap();
        (library, connection, directory)
    }

    fn insert_x_video(library: &Library, connection: &Connection) -> i64 {
        let hash = "b".repeat(64);
        library
            .write_if_absent(&library.blob_path(&hash, "mp4"), b"one set of video bytes")
            .unwrap();
        connection
            .execute(
                "INSERT INTO assets
                    (hash, ext, mime, width, height, bytes, original_name,
                     source_url, imported_at, kind, state, remote_url, content_hash,
                     posted_at)
                 VALUES (?1, 'mp4', 'video/mp4', 1920, 1080, 22,
                         '2026-09-15_artist_demo_12345_0.mp4',
                         'https://x.com/artist/status/12345', 1, 'video', 'local',
                         'https://video.twimg.com/demo.mp4', ?1,
                         '2026-09-15T12:00:00Z')",
                [&hash],
            )
            .unwrap();
        connection.last_insert_rowid()
    }

    #[test]
    fn path_is_grouped_by_date_and_author() {
        let video = XVideo {
            id: 1,
            hash: "a".repeat(64),
            ext: "MP4".into(),
            original_name: Some("2026-08-05_Lovable_design_2085043732903301438_0.mp4".into()),
            source_url: "https://x.com/Lovable/status/2085043732903301438".into(),
            posted_at: Some("2026-08-05T16:42:18Z".into()),
        };
        assert_eq!(
            relative_path(&video),
            PathBuf::from("X Downloads/Videos/2026/08 August/@Lovable/2026-08-05_Lovable_design_2085043732903301438_0.mp4")
        );
    }

    #[test]
    fn stored_paths_cannot_escape_the_library() {
        let root = std::env::temp_dir().join("burrow-x-path-test");
        let lib = Library::open(&root).unwrap();
        assert!(resolve_stored_path(&lib, "X Downloads/Videos/a.mp4").is_some());
        assert!(resolve_stored_path(&lib, "../outside.mp4").is_none());
        assert!(resolve_stored_path(&lib, "C:\\outside.mp4").is_none());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn organiser_creates_one_file_name_without_copying_the_bytes() {
        let (library, connection, directory) = fixture("hard-link");
        let asset_id = insert_x_video(&library, &connection);
        assert!(organize_asset(&library, &connection, asset_id).unwrap());

        let relative: String = connection
            .query_row(
                "SELECT relative_path FROM x_download_paths WHERE asset_id=?1",
                [asset_id],
                |row| row.get(0),
            )
            .unwrap();
        let friendly = resolve_stored_path(&library, &relative).unwrap();
        assert_eq!(std::fs::read(&friendly).unwrap(), b"one set of video bytes");
        assert_eq!(
            std::fs::metadata(&friendly).unwrap().len(),
            std::fs::metadata(library.blob_path(&"b".repeat(64), "mp4"))
                .unwrap()
                .len()
        );

        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn deleting_an_asset_removes_its_friendly_hard_link() {
        let (library, mut connection, directory) = fixture("delete");
        let asset_id = insert_x_video(&library, &connection);
        organize_asset(&library, &connection, asset_id).unwrap();
        let relative: String = connection
            .query_row(
                "SELECT relative_path FROM x_download_paths WHERE asset_id=?1",
                [asset_id],
                |row| row.get(0),
            )
            .unwrap();
        let friendly = resolve_stored_path(&library, &relative).unwrap();

        let report = crate::ingest::delete_assets(&library, &mut connection, &[asset_id]).unwrap();
        assert_eq!(report.deleted, 1);
        assert!(!friendly.exists());
        assert!(!library.blob_path(&"b".repeat(64), "mp4").exists());

        std::fs::remove_dir_all(directory).ok();
    }

    fn stored_path(connection: &Connection, id: i64) -> String {
        connection
            .query_row(
                "SELECT relative_path FROM x_download_paths WHERE asset_id=?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
            .replace('\\', "/")
    }

    #[test]
    fn post_numbers_give_the_post_date() {
        assert_eq!(
            post_date("2085043732903301438").unwrap()[..10],
            *"2026-08-05"
        );
        for undated in ["12345", "", "post", "99999999999999999999999"] {
            assert_eq!(post_date(undated), None);
        }
    }

    #[test]
    fn folders_say_so_when_there_is_no_post_date() {
        assert_eq!(folder_date(None), None);
        assert_eq!(folder_date(Some("2026-13-01")), None);
        assert_eq!(folder_date(Some("2026-00-01")), None);
        assert_eq!(
            folder_date(Some("2026-12-01")),
            Some(("2026".into(), "12 December".into()))
        );
        let (library, connection, directory) = fixture("undated");
        let id = insert_x_video(&library, &connection);
        connection
            .execute("UPDATE assets SET posted_at=NULL", [])
            .unwrap();
        organize_existing(&library, &connection).unwrap();
        assert!(
            stored_path(&connection, id).starts_with("X Downloads/Videos/No post date/@artist/")
        );
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn an_old_unknown_folder_is_moved_without_losing_the_file() {
        let (library, connection, directory) = fixture("unknown");
        let id = insert_x_video(&library, &connection);
        connection
            .execute(
                "UPDATE assets SET posted_at=NULL,
                        source_url='https://x.com/artist/status/2085043732903301438'",
                [],
            )
            .unwrap();
        let old = "X Downloads/Videos/Unknown date/Unknown month/@artist/old.mp4";
        let old_file = library.root().join(old);
        std::fs::create_dir_all(old_file.parent().unwrap()).unwrap();
        // Different bytes stand for a file the user has since edited.
        std::fs::write(&old_file, b"edited by the user").unwrap();
        connection
            .execute(
                "INSERT INTO x_download_paths VALUES (?1, ?2)",
                rusqlite::params![id, old],
            )
            .unwrap();

        organize_existing(&library, &connection).unwrap();
        let moved = stored_path(&connection, id);
        assert!(moved.starts_with("X Downloads/Videos/2026/08 August/@artist/"));
        assert_eq!(
            std::fs::read(library.root().join(&moved)).unwrap(),
            b"edited by the user"
        );
        assert!(!root(&library).join("Unknown date").exists());

        // Opening the app again changes nothing.
        assert_eq!(organize_existing(&library, &connection).unwrap(), 0);
        assert_eq!(stored_path(&connection, id), moved);
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn videos_with_the_same_name_both_keep_a_file() {
        let (library, connection, directory) = fixture("same-name");
        let first = insert_x_video(&library, &connection);
        let hash = "c".repeat(64);
        library
            .write_if_absent(&library.blob_path(&hash, "mp4"), b"another video")
            .unwrap();
        connection
            .execute(
                "INSERT INTO assets (hash, ext, mime, width, height, bytes, original_name,
                    source_url, imported_at, kind, state, content_hash, posted_at)
                 SELECT ?1, ext, mime, width, height, 13, original_name,
                    source_url, 2, kind, state, ?1, posted_at FROM assets WHERE id=?2",
                rusqlite::params![hash, first],
            )
            .unwrap();
        let second = connection.last_insert_rowid();
        organize_existing(&library, &connection).unwrap();
        organize_existing(&library, &connection).unwrap();
        assert!(stored_path(&connection, second).ends_with(" (2).mp4"));
        let read = |id| std::fs::read(library.root().join(stored_path(&connection, id))).unwrap();
        assert_eq!(read(first), b"one set of video bytes");
        assert_eq!(read(second), b"another video");
        std::fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn show_in_folder_picks_the_file_a_person_would_recognise() {
        let (library, connection, directory) = fixture("reveal");
        let id = insert_x_video(&library, &connection);
        let blob = library.blob_path(&"b".repeat(64), "mp4");
        assert_eq!(saved_file(&library, &connection, id).unwrap(), blob);

        organize_asset(&library, &connection, id).unwrap();
        let readable = library.root().join(stored_path(&connection, id));
        assert_eq!(saved_file(&library, &connection, id).unwrap(), readable);

        // The user's own file wins, and a missing one is reported.
        let original = directory.join("my video.mp4");
        std::fs::write(&original, b"mine").unwrap();
        connection
            .execute(
                "UPDATE assets SET local_path=?1",
                [original.to_string_lossy()],
            )
            .unwrap();
        assert_eq!(saved_file(&library, &connection, id).unwrap(), original);
        std::fs::remove_file(&original).unwrap();
        assert!(saved_file(&library, &connection, id).is_err());

        connection
            .execute("UPDATE assets SET local_path=NULL, state='linked'", [])
            .unwrap();
        let message = saved_file(&library, &connection, id)
            .unwrap_err()
            .to_string();
        assert!(message.contains("online link"), "{message}");
        assert!(saved_file(&library, &connection, 999).is_err());
        std::fs::remove_dir_all(directory).ok();
    }
}
