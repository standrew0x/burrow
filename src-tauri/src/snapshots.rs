//! Readable video screenshot paths. Keep content-addressed originals in blobs
//! so existing boards, thumbnails and library references never move.
use crate::{
    error::{Error, Result},
    store::Library,
};
use rusqlite::{Connection, OptionalExtension};
use std::path::{Component, Path, PathBuf};

const ROOT: &str = "Screenshots";
pub fn root(lib: &Library) -> PathBuf {
    lib.root().join(ROOT)
}

pub fn safe_stem(original_name: Option<&str>) -> String {
    let stem = original_name
        .and_then(|name| Path::new(name).file_stem())
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".into());
    let cleaned: String = stem
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .take(80)
        .collect();
    let cleaned = cleaned.trim().trim_end_matches([' ', '.']);
    let device = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && matches!(device.as_bytes()[3], b'1'..=b'9'));
    if cleaned.is_empty() {
        "video".into()
    } else if reserved {
        format!("_{cleaned}")
    } else {
        cleaned.into()
    }
}

pub fn filename(video_name: Option<&str>, position_ms: i64) -> String {
    let ms = position_ms.max(0);
    format!(
        "{} - {:02}-{:02}-{:02}.{:03}.png",
        safe_stem(video_name),
        ms / 3_600_000,
        (ms / 60_000) % 60,
        (ms / 1000) % 60,
        ms % 1000
    )
}

fn parse_legacy_name(name: &str) -> Option<(String, i64)> {
    let (stem, time) = name.strip_suffix(".png")?.rsplit_once(" - ")?;
    let (hms, millis) = time.split_once('.')?;
    let parts: Vec<_> = hms.split('-').collect();
    if stem.is_empty()
        || parts.len() != 3
        || parts[0].len() < 2
        || parts[1].len() != 2
        || parts[2].len() != 2
        || millis.len() != 3
        || !parts
            .iter()
            .chain(std::iter::once(&millis))
            .all(|part| part.bytes().all(|ch| ch.is_ascii_digit()))
    {
        return None;
    }
    let hours = parts[0].parse::<i64>().ok()?;
    let minutes = parts[1].parse::<i64>().ok()?;
    let seconds = parts[2].parse::<i64>().ok()?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    let ms = hours
        .checked_mul(3_600_000)?
        .checked_add(minutes * 60_000)?
        .checked_add(seconds * 1000)?
        .checked_add(millis.parse::<i64>().ok()?)?;
    Some((stem.into(), ms))
}

pub fn resolve_path(lib: &Library, relative: &str) -> Option<PathBuf> {
    let components: Vec<_> = Path::new(relative).components().collect();
    match components.as_slice() {
        [Component::Normal(directory), Component::Normal(name)]
            if *directory == std::ffi::OsStr::new(ROOT) && !name.is_empty() =>
        {
            Some(lib.root().join(relative))
        }
        _ => None,
    }
}

/// One set of bytes on NTFS; copy only on custom filesystems without hard
/// links. Neither path replaces an existing file.
fn create_named_file(source: &Path, destination: &Path) -> Result<bool> {
    match std::fs::hard_link(source, destination) {
        Ok(()) => return Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(_) => {}
    }
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(Error::io(destination, error)),
    };
    let result = (|| {
        let mut input = std::fs::File::open(source)?;
        std::io::copy(&mut input, &mut file)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = result {
        let _ = std::fs::remove_file(destination);
        return Err(Error::io(destination, error));
    }
    Ok(true)
}

pub fn record(
    lib: &Library,
    conn: &Connection,
    asset_id: i64,
    source_asset_id: Option<i64>,
    video_name: &str,
    position_ms: i64,
) -> Result<PathBuf> {
    let (hash, ext): (String, String) = conn.query_row(
        "SELECT hash, ext FROM assets WHERE id=?1 AND state='local' AND kind='image' AND lower(ext)='png'",
        [asset_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let source = lib.blob_path(&hash, &ext);
    if !source.is_file() {
        return Err(Error::Media(
            "The snapshot's library image is missing.".into(),
        ));
    }
    std::fs::create_dir_all(root(lib)).map_err(|error| Error::io(root(lib), error))?;
    let position_ms = position_ms.max(0);
    let previous: Option<String> = conn.query_row(
        "SELECT relative_path FROM video_snapshots WHERE asset_id=?1 AND video_name=?2 AND position_ms=?3",
        rusqlite::params![asset_id, video_name, position_ms], |row| row.get(0)).optional()?;
    if let Some(path) = previous.as_deref().and_then(|path| resolve_path(lib, path)) {
        if path.is_file() {
            return Ok(path);
        }
        if create_named_file(&source, &path)? || path.is_file() {
            return Ok(path);
        }
    }
    // Legacy names are extension-free already. Preserve dots in those stems.
    let base = filename(Some(&format!("{video_name}.mp4")), position_ms);
    let stem = base.strip_suffix(".png").expect("PNG filename");
    for ordinal in 1..=10_000 {
        let name = if ordinal == 1 {
            base.clone()
        } else {
            format!("{stem} ({ordinal}).png")
        };
        let relative = PathBuf::from(ROOT)
            .join(name)
            .to_string_lossy()
            .into_owned();
        let destination = lib.root().join(&relative);
        let held: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM video_snapshots WHERE relative_path=?1)",
            [&relative],
            |row| row.get(0),
        )?;
        if held {
            continue;
        }
        let created = create_named_file(&source, &destination)?;
        // An unregistered file belongs to the user, even when its bytes match.
        if !created {
            continue;
        }
        let inserted = conn.execute("INSERT OR IGNORE INTO video_snapshots
            (asset_id, source_asset_id, position_ms, video_name, relative_path) VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![asset_id, source_asset_id, position_ms, video_name, relative])?;
        if inserted > 0 {
            return Ok(destination);
        }
        if let Some(existing) = conn
            .query_row(
                "SELECT relative_path FROM video_snapshots
            WHERE asset_id=?1 AND video_name=?2 AND position_ms=?3",
                rusqlite::params![asset_id, video_name, position_ms],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            if created && existing != relative {
                let _ = std::fs::remove_file(&destination);
            }
            return resolve_path(lib, &existing)
                .ok_or_else(|| Error::Media("Invalid snapshot folder entry.".into()));
        }
    }
    Err(Error::Media(
        "Too many screenshots have the same name and timestamp.".into(),
    ))
}

/// Backfill only Burrow's exact timestamped snapshot naming convention, not
/// arbitrary PNG imports, thumbnails or VLC captures.
pub fn organize_existing(lib: &Library, conn: &Connection) -> Result<usize> {
    std::fs::create_dir_all(root(lib)).map_err(|error| Error::io(root(lib), error))?;
    let mut statement = conn.prepare(
        "SELECT id, original_name FROM assets
        WHERE state='local' AND kind='image' AND lower(ext)='png' AND original_name IS NOT NULL
          AND NOT EXISTS(SELECT 1 FROM video_snapshots s WHERE s.asset_id=assets.id)",
    )?;
    let candidates = statement
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut created = 0;
    for (id, name) in candidates {
        if let Some((video_name, position_ms)) = parse_legacy_name(&name) {
            record(lib, conn, id, None, &video_name, position_ms)?;
            created += 1;
        }
    }
    let mut statement = conn.prepare(
        "SELECT asset_id, source_asset_id, video_name, position_ms FROM video_snapshots",
    )?;
    let records = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, source_id, name, position_ms) in records {
        record(lib, conn, id, source_id, &name, position_ms)?;
    }
    Ok(created)
}

pub fn paths_for_assets(
    lib: &Library,
    conn: &Connection,
    asset_ids: &[i64],
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut statement =
        conn.prepare("SELECT relative_path FROM video_snapshots WHERE asset_id=?1")?;
    for id in asset_ids {
        for relative in statement.query_map([id], |row| row.get::<_, String>(0))? {
            if let Some(path) = resolve_path(lib, &relative?) {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Library, Connection, PathBuf) {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("burrow-screenshots-{}-{nonce}", std::process::id()));
        let lib = Library::open(&directory).unwrap();
        let conn = crate::db::open(&lib.db_path()).unwrap();
        (lib, conn, directory)
    }
    fn image(lib: &Library, conn: &Connection, name: &str, bytes: &[u8]) -> i64 {
        let hash = crate::store::hash_bytes(bytes);
        lib.write_if_absent(&lib.blob_path(&hash, "png"), bytes)
            .unwrap();
        conn.execute("INSERT INTO assets (hash,ext,mime,width,height,bytes,original_name,imported_at,kind,state)
            VALUES (?1,'png','image/png',10,10,?2,?3,1,'image','local')", rusqlite::params![hash, bytes.len() as i64, name]).unwrap();
        conn.last_insert_rowid()
    }
    #[test]
    fn filenames_include_video_position_and_are_windows_safe() {
        assert_eq!(
            filename(Some("My video.mp4"), 83_456),
            "My video - 00-01-23.456.png"
        );
        assert_eq!(
            filename(Some("a<b>:c?.mp4"), 3_661_007),
            "a_b__c_ - 01-01-01.007.png"
        );
        assert_eq!(filename(Some("CON.mp4"), 0), "_CON - 00-00-00.000.png");
        assert_eq!(filename(None, -1), "video - 00-00-00.000.png");
        assert_eq!(
            parse_legacy_name("My.v2 - 00-01-23.456.png"),
            Some(("My.v2".into(), 83_456))
        );
        for invalid in [
            "photo.png",
            "vlcsnap-2026-10-29-10h00m.png",
            "clip - 00-60-00.000.png",
            "clip - 00-00-01.x00.png",
        ] {
            assert!(parse_legacy_name(invalid).is_none());
        }
    }
    #[test]
    fn readable_path_is_idempotent_and_keeps_the_original() {
        let (lib, conn, directory) = fixture();
        let id = image(
            &lib,
            &conn,
            "My video - 00-01-23.456.png",
            b"snapshot bytes",
        );
        let path = record(&lib, &conn, id, None, "My video", 83_456).unwrap();
        assert_eq!(path, root(&lib).join("My video - 00-01-23.456.png"));
        assert_eq!(std::fs::read(&path).unwrap(), b"snapshot bytes");
        assert!(lib
            .blob_path(&crate::store::hash_bytes(b"snapshot bytes"), "png")
            .is_file());
        assert_eq!(
            record(&lib, &conn, id, None, "My video", 83_456).unwrap(),
            path
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM video_snapshots", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        std::fs::remove_file(&path).unwrap();
        organize_existing(&lib, &conn).unwrap();
        assert!(path.is_file());
        std::fs::remove_dir_all(directory).ok();
    }
    #[test]
    fn backfill_only_handles_burrow_generated_names() {
        let (lib, conn, directory) = fixture();
        image(
            &lib,
            &conn,
            "Some.video - 00-00-09.818.png",
            b"burrow snapshot",
        );
        image(
            &lib,
            &conn,
            "vlcsnap-2026-09-13-23h15m48s367.png",
            b"vlc snapshot",
        );
        image(&lib, &conn, "Poster.png", b"normal image");
        assert_eq!(organize_existing(&lib, &conn).unwrap(), 1);
        assert_eq!(organize_existing(&lib, &conn).unwrap(), 0);
        assert!(root(&lib).join("Some.video - 00-00-09.818.png").is_file());
        assert_eq!(std::fs::read_dir(root(&lib)).unwrap().count(), 1);
        assert_eq!(
            conn.query_row("SELECT count(*) FROM assets", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            3
        );
        std::fs::remove_dir_all(directory).ok();
    }
    #[test]
    fn collisions_never_replace_existing_files() {
        let (lib, conn, directory) = fixture();
        std::fs::create_dir_all(root(&lib)).unwrap();
        let existing = root(&lib).join("Video - 00-00-01.000.png");
        std::fs::write(&existing, b"unrelated user file").unwrap();
        let a = image(&lib, &conn, "A.png", b"first frame");
        let b = image(&lib, &conn, "B.png", b"second frame");
        let first = record(&lib, &conn, a, None, "Video", 1000).unwrap();
        let second = record(&lib, &conn, b, None, "Video", 1000).unwrap();
        assert!(first.ends_with("Video - 00-00-01.000 (2).png"));
        assert!(second.ends_with("Video - 00-00-01.000 (3).png"));
        assert_eq!(std::fs::read(existing).unwrap(), b"unrelated user file");
        std::fs::remove_dir_all(directory).ok();
    }
    #[test]
    fn deduplicated_frames_can_have_names_from_multiple_videos() {
        let (lib, mut conn, directory) = fixture();
        let id = image(&lib, &conn, "A.png", b"same frame");
        let a = record(&lib, &conn, id, None, "First video", 10).unwrap();
        let b = record(&lib, &conn, id, None, "Second video", 2000).unwrap();
        assert!(a.is_file() && b.is_file());
        crate::ingest::delete_assets(&lib, &mut conn, &[id]).unwrap();
        assert!(!a.exists() && !b.exists());
        assert_eq!(
            conn.query_row("SELECT count(*) FROM video_snapshots", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        std::fs::remove_dir_all(directory).ok();
    }
    #[test]
    fn deleting_the_source_video_keeps_the_saved_screenshot() {
        let (lib, mut conn, directory) = fixture();
        conn.execute(
            "INSERT INTO assets(hash,ext,mime,width,height,bytes,imported_at,kind,state)
            VALUES (?1,'mp4','video/mp4',10,10,0,1,'video','local')",
            ["f".repeat(64)],
        )
        .unwrap();
        let source = conn.last_insert_rowid();
        let id = image(&lib, &conn, "Video - 00-00-00.100.png", b"saved frame");
        let path = record(&lib, &conn, id, Some(source), "Video", 100).unwrap();
        crate::ingest::delete_assets(&lib, &mut conn, &[source]).unwrap();
        assert!(path.exists());
        let remaining: Option<i64> = conn
            .query_row(
                "SELECT source_asset_id FROM video_snapshots WHERE asset_id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, None);
        std::fs::remove_dir_all(directory).ok();
    }
    #[test]
    fn recorded_paths_cannot_leave_the_screenshots_folder() {
        let (lib, _, directory) = fixture();
        assert!(resolve_path(&lib, "Screenshots/frame.png").is_some());
        for invalid in [
            "../frame.png",
            "Screenshots/../../frame.png",
            "blobs/frame.png",
            "C:\\outside.png",
            "/tmp/frame.png",
            "Screenshots/sub/frame.png",
        ] {
            assert!(resolve_path(&lib, invalid).is_none());
        }
        std::fs::remove_dir_all(directory).ok();
    }
}
