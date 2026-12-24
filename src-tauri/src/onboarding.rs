//! Local, per-library onboarding. No account, telemetry or network requests.
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    ingest::{self, ImportReport},
    store::Library,
};

const KEY: &str = "onboarding-v1";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Welcome,
    Active,
    Skipped,
    Complete,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Tip {
    Selection,
    Search,
    Viewer,
    Video,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub mode: Mode,
    pub viewed_reference: bool,
    pub dismissed_tips: Vec<Tip>,
}

impl Progress {
    fn new(mode: Mode) -> Self {
        Self {
            mode,
            viewed_reference: false,
            dismissed_tips: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub progress: Progress,
    pub has_references: bool,
    pub has_boards: bool,
    pub has_board_references: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Action {
    Start,
    Skip,
    Replay,
    Finish,
    Viewed,
    DismissTip { tip: Tip },
}

fn stored(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM app_preferences WHERE key=?1",
            [KEY],
            |r| r.get(0),
        )
        .optional()?)
}

fn save(conn: &Connection, progress: &Progress) -> Result<()> {
    let value = serde_json::to_string(progress)
        .map_err(|_| Error::Media("Could not save the getting-started guide.".into()))?;
    conn.execute(
        "INSERT INTO app_preferences(key,value) VALUES (?1,?2)
        ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        rusqlite::params![KEY, value],
    )?;
    Ok(())
}

pub fn initialize(conn: &Connection, existing_library: bool) -> Result<()> {
    if stored(conn)?.is_none() {
        save(
            conn,
            &Progress::new(if existing_library {
                Mode::Skipped
            } else {
                Mode::Welcome
            }),
        )?;
    }
    Ok(())
}

pub fn status(conn: &Connection) -> Result<Status> {
    // Unknown or damaged progress never interrupts an established library.
    let progress = stored(conn)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| Progress::new(Mode::Skipped));
    Ok(Status {
        progress,
        has_references: conn.query_row("SELECT EXISTS(SELECT 1 FROM assets)", [], |r| r.get(0))?,
        has_boards: conn.query_row("SELECT EXISTS(SELECT 1 FROM boards)", [], |r| r.get(0))?,
        has_board_references: conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM board_items)",
            [],
            |r| r.get(0),
        )?,
    })
}

pub fn update(conn: &Connection, action: Action) -> Result<Status> {
    let mut current = status(conn)?;
    match action {
        Action::Start => current.progress.mode = Mode::Active,
        Action::Skip => current.progress.mode = Mode::Skipped,
        Action::Replay => current.progress = Progress::new(Mode::Welcome),
        Action::Viewed => {
            if current.has_references && current.progress.mode == Mode::Active {
                current.progress.viewed_reference = true;
            }
        }
        Action::Finish => {
            if !current.has_references
                || !current.has_board_references
                || !current.progress.viewed_reference
            {
                return Err(Error::Media("Save a reference, add it to a board, and open it first. You can also skip the guide.".into()));
            }
            current.progress.mode = Mode::Complete;
        }
        Action::DismissTip { tip } => {
            if !current.progress.dismissed_tips.contains(&tip) {
                current.progress.dismissed_tips.push(tip);
            }
        }
    }
    save(conn, &current.progress)?;
    Ok(current)
}

pub fn add_examples(library: &Library, conn: &mut Connection) -> Result<ImportReport> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("burrow-examples-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| Error::io(&dir, e))?;
    let samples: [(&str, &[u8]); 3] = [
        (
            "Example - Colour study.png",
            include_bytes!("../../assets/onboarding/colour.png"),
        ),
        (
            "Example - Layout study.png",
            include_bytes!("../../assets/onboarding/layout.png"),
        ),
        (
            "Example - Light study.png",
            include_bytes!("../../assets/onboarding/light.png"),
        ),
    ];
    let paths: Vec<_> = samples.iter().map(|(name, _)| dir.join(name)).collect();
    let result = (|| {
        for ((_, bytes), path) in samples.iter().zip(&paths) {
            std::fs::write(path, bytes).map_err(|e| Error::io(path, e))?;
        }
        ingest::import_owned_paths(library, conn, &paths)
    })();
    // Only the exact temporary files created above are removed, never references.
    for path in &paths {
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_dir(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_libraries_get_an_automatic_welcome() {
        let new = crate::db::open_in_memory().unwrap();
        initialize(&new, false).unwrap();
        assert_eq!(status(&new).unwrap().progress.mode, Mode::Welcome);
        update(&new, Action::Skip).unwrap();
        initialize(&new, false).unwrap();
        assert_eq!(status(&new).unwrap().progress.mode, Mode::Skipped);
        let old_empty = crate::db::open_in_memory().unwrap();
        initialize(&old_empty, true).unwrap();
        assert_eq!(status(&old_empty).unwrap().progress.mode, Mode::Skipped);
        update(&old_empty, Action::Replay).unwrap();
        assert_eq!(status(&old_empty).unwrap().progress.mode, Mode::Welcome);
    }

    #[test]
    fn progress_requires_real_actions_and_survives_reopening() {
        let dir = std::env::temp_dir().join(format!(
            "burrow-guide-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let library = Library::open(&dir).unwrap();
        let mut conn = crate::db::open(&library.db_path()).unwrap();
        initialize(&conn, false).unwrap();
        update(&conn, Action::Start).unwrap();
        assert!(update(&conn, Action::Finish).is_err());
        let examples = add_examples(&library, &mut conn).unwrap();
        assert!(examples.failed.is_empty());
        assert_eq!(examples.imported.len(), 3);
        assert_eq!(add_examples(&library, &mut conn).unwrap().duplicates, 3);
        let board = crate::boards::create_board(&conn, "First board").unwrap();
        crate::boards::add_to_board(&mut conn, board.id, &[examples.imported[0].id]).unwrap();
        update(&conn, Action::Viewed).unwrap();
        update(&conn, Action::Finish).unwrap();
        update(&conn, Action::DismissTip { tip: Tip::Video }).unwrap();
        drop(conn);
        let conn = crate::db::open(&library.db_path()).unwrap();
        initialize(&conn, true).unwrap();
        let saved = status(&conn).unwrap();
        assert_eq!(saved.progress.mode, Mode::Complete);
        assert_eq!(saved.progress.dismissed_tips, [Tip::Video]);
        assert!(saved.has_references && saved.has_board_references);
        for asset in examples.imported {
            assert!(std::path::Path::new(&asset.blob_path).is_file());
        }
        // Test data is retained in the temporary fixture, without touching a real library.
    }
}
