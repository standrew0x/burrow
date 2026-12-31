//! Tauri command surface.

use std::path::PathBuf;
use std::sync::Mutex;

use rusqlite::Connection;

use crate::error::{Error, Result};
use crate::ingest::{self, AssetRow, AssetState, ColorMatch, ImportReport, MediaKind};
use crate::store::Library;

#[tauri::command]
pub async fn openboard_status(
    state: tauri::State<'_, AppState>,
) -> Result<crate::openboard::Status> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || crate::openboard::status(&root))
        .await
        .map_err(|_| Error::Media("Openboard connection check stopped.".into()))?
}
#[tauri::command]
pub async fn openboard_open(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<crate::openboard::Status> {
    use tauri_plugin_opener::OpenerExt;
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        crate::openboard::start(&root, |shortcut| {
            app.opener()
                .open_path(shortcut.to_string_lossy(), None::<&str>)
                .is_ok()
        })
    })
    .await
    .map_err(|_| Error::Media("Opening Openboard stopped.".into()))?
}
#[tauri::command]
pub async fn openboard_pair(
    state: tauri::State<'_, AppState>,
    code: String,
    port: u16,
) -> Result<crate::openboard::Status> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || crate::openboard::pair(&root, &code, port))
        .await
        .map_err(|_| Error::Media("Openboard pairing stopped.".into()))?
}
#[tauri::command]
pub async fn openboard_boards(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<crate::openboard::Board>> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || crate::openboard::boards(&root))
        .await
        .map_err(|_| Error::Media("Openboard board lookup stopped.".into()))?
}
#[tauri::command]
pub async fn openboard_disconnect(state: tauri::State<'_, AppState>) -> Result<()> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || crate::openboard::disconnect(&root))
        .await
        .map_err(|_| Error::Media("Openboard disconnect stopped.".into()))?
}
#[tauri::command]
pub async fn openboard_send(
    state: tauri::State<'_, AppState>,
    asset_ids: Vec<i64>,
    board_id: String,
    copy: bool,
) -> Result<crate::openboard::SendReport> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        crate::openboard::send(&root, asset_ids, &board_id, copy)
    })
    .await
    .map_err(|_| {
        Error::Media("Sending to Openboard stopped. Check the board before retrying.".into())
    })?
}

/// The reference Openboard asked to show, once.
#[tauri::command]
pub fn take_show_request(
    state: tauri::State<'_, AppState>,
    pending: tauri::State<'_, crate::show::Pending>,
) -> Result<Option<crate::show::Shown>> {
    let request = pending.0.lock().ok().and_then(|mut key| key.take());
    let Some(key) = request else {
        return Ok(None);
    };
    let conn = state
        .conn
        .lock()
        .map_err(|_| Error::Media("The library is busy. Try again.".into()))?;
    crate::show::find(&state.library, &conn, &key).map(Some)
}

/// Default OkLab radius for colour search.
///
/// Tuned against a 24-image library of architectural photos, which is close to
/// a worst case: everything shares sky and glass, so the palettes overlap
/// heavily. Match counts at each radius were 5 / 10 / 19 / 22 for 0.03 / 0.05 /
/// 0.08 / 0.12. Past ~0.08 the filter hands back most of the library and stops
/// being a filter. 0.05 errs tight on purpose -- too few results is a visible,
/// recoverable state (widen the search), while too many just looks broken.
const DEFAULT_COLOR_TOLERANCE: f32 = 0.05;
const DEFAULT_PAGE_SIZE: i64 = 200;

pub struct AppState {
    pub library: Library,
    /// Single writer connection behind a mutex. SQLite in WAL mode allows
    /// concurrent readers, but every command here goes through one handle;
    /// splitting reads onto a pool is a later optimisation, not a correctness
    /// requirement.
    pub conn: Mutex<Connection>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoSnapshot {
    pub asset: AssetRow,
    pub duplicate: bool,
    pub captured_at_ms: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipResult {
    pub asset: AssetRow,
}

fn safe_snapshot_stem(original_name: Option<&str>) -> String {
    let stem = original_name
        .and_then(|name| {
            PathBuf::from(name)
                .file_stem()
                .map(|value| value.to_owned())
        })
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "video".to_string());
    let cleaned: String = stem
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .take(80)
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.');
    if cleaned.is_empty() {
        "video".to_string()
    } else {
        cleaned.to_string()
    }
}

fn snapshot_name(original_name: Option<&str>, position_ms: i64) -> String {
    crate::snapshots::filename(original_name, position_ms)
}

fn clip_time(position_ms: i64) -> String {
    let total_seconds = position_ms.max(0) / 1_000;
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds / 60) % 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn virtual_clip_name(source: &AssetRow, name: Option<&str>, start_ms: i64, end_ms: i64) -> String {
    let supplied = name.unwrap_or_default().trim();
    if !supplied.is_empty() {
        return supplied.chars().take(160).collect();
    }
    let base = source
        .original_name
        .as_deref()
        .unwrap_or("Video")
        .trim_end_matches(".mp4");
    format!(
        "{} · clip {}–{}",
        base,
        clip_time(start_ms),
        clip_time(end_ms)
    )
    .chars()
    .take(160)
    .collect()
}

#[allow(clippy::too_many_arguments)]
fn create_virtual_clip_record(
    library: &Library,
    conn: &mut Connection,
    asset_id: i64,
    start_ms: i64,
    end_ms: i64,
    name: Option<&str>,
    board_id: Option<i64>,
    quality_url: Option<&str>,
) -> Result<ClipResult> {
    let source = ingest::asset_by_id(library, conn, asset_id)?
        .ok_or_else(|| Error::Media("that video is no longer in the library".to_string()))?;
    if source.kind != MediaKind::Video || source.state != AssetState::Linked {
        return Err(Error::Media(
            "virtual clips can only be made from linked videos".to_string(),
        ));
    }
    if source.clip_source_asset_id.is_some() {
        return Err(Error::Media(
            "open the original video to make another virtual clip".to_string(),
        ));
    }
    let is_instagram = source
        .source_url
        .as_deref()
        .and_then(|page| reqwest::Url::parse(page).ok())
        .is_some_and(|url| crate::instagram::canonical_url(&url).is_ok());
    let is_vimeo = source
        .source_url
        .as_deref()
        .and_then(|page| reqwest::Url::parse(page).ok())
        .is_some_and(|url| crate::vimeo::canonical_url(&url).is_ok());
    let streamable = source.remote_url.as_deref().is_some_and(|url| {
        crate::xsync::is_x_media(url)
            || (is_instagram && crate::instagram::is_media_url(url))
            || (is_vimeo && crate::vimeo::is_media_url(url))
    });
    if !streamable {
        return Err(Error::Media(
            "virtual clips currently require a streamable X, Instagram or Vimeo video".to_string(),
        ));
    }
    if start_ms < 0 || end_ms <= start_ms || end_ms - start_ms < 10 {
        return Err(Error::Media(
            "choose an end point after the start point".to_string(),
        ));
    }
    if source
        .duration_ms
        .is_some_and(|duration| end_ms > duration + 50)
    {
        return Err(Error::Media(
            "the clip end is past the end of the source video".to_string(),
        ));
    }
    if quality_url.is_some_and(|url| is_instagram || is_vimeo || !crate::xsync::is_x_media(url)) {
        return Err(Error::Media(
            "the selected video quality is not hosted by X".to_string(),
        ));
    }

    let imported_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_micros() as i64)
        .unwrap_or(0);
    let nonce = format!("virtual-clip:{asset_id}:{start_ms}:{end_ms}:{imported_at}");
    let hash = blake3::hash(nonce.as_bytes()).to_hex().to_string();
    let clip_name = virtual_clip_name(&source, name, start_ms, end_ms);
    let source_thumb = library.thumb_path(&source.hash);
    let thumb_bytes =
        std::fs::read(&source_thumb).map_err(|error| Error::io(&source_thumb, error))?;
    let clip_thumb = library.thumb_path(&hash);
    let wrote_thumb = library.write_if_absent(&clip_thumb, &thumb_bytes)?;

    let result = (|| -> Result<i64> {
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO assets
                (hash, kind, duration_ms, ext, mime, width, height, bytes,
                 original_name, source_url, imported_at, state, remote_url,
                 content_hash, posted_at, x_bookmark_sort_index,
                 video_variants_json, clip_source_asset_id, clip_start_ms,
                 clip_end_ms, clip_quality_url)
             VALUES (?1, 'video', ?2, ?3, ?4, ?5, ?6, 0,
                     ?7, ?8, ?9, 'linked', NULL, NULL, ?10, NULL,
                     NULL, ?11, ?12, ?13, ?14)",
            rusqlite::params![
                hash,
                end_ms - start_ms,
                source.ext,
                source.mime,
                source.width,
                source.height,
                clip_name,
                source.source_url,
                imported_at,
                source.posted_at,
                source.id,
                start_ms,
                end_ms,
                quality_url,
            ],
        )?;
        let clip_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO swatches (asset_id, ordinal, weight, l, a, b, hex)
             SELECT ?1, ordinal, weight, l, a, b, hex
               FROM swatches WHERE asset_id = ?2",
            rusqlite::params![clip_id, source.id],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO board_items (board_id, asset_id, added_at)
             SELECT board_id, ?1, ?2 FROM board_items WHERE asset_id = ?3",
            rusqlite::params![clip_id, imported_at / 1_000_000, source.id],
        )?;
        if let Some(board_id) = board_id {
            tx.execute(
                "INSERT OR IGNORE INTO board_items (board_id, asset_id, added_at)
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![board_id, clip_id, imported_at / 1_000_000],
            )?;
        }
        tx.commit()?;
        Ok(clip_id)
    })();

    let clip_id = match result {
        Ok(id) => id,
        Err(error) => {
            if wrote_thumb {
                let _ = std::fs::remove_file(&clip_thumb);
            }
            return Err(error);
        }
    };
    let asset = ingest::asset_by_id(library, conn, clip_id)?
        .ok_or_else(|| Error::Media("the virtual clip could not be found".to_string()))?;
    Ok(ClipResult { asset })
}

fn render_local_clip_record(
    library_root: PathBuf,
    source: AssetRow,
    start_ms: i64,
    end_ms: i64,
    name: Option<String>,
    board_id: Option<i64>,
    precise: bool,
) -> Result<ClipResult> {
    let clip_name = virtual_clip_name(&source, name.as_deref(), start_ms, end_ms);
    let output_name = format!("{}.mp4", safe_snapshot_stem(Some(&clip_name)));
    let output_path = snapshot_temp_path(&output_name)?;
    let cleanup_dir = output_path.parent().map(PathBuf::from);
    let result = (|| {
        crate::video::render_clip(
            std::path::Path::new(&source.blob_path),
            &output_path,
            start_ms,
            end_ms,
            precise,
        )?;
        let library = Library::open(&library_root)?;
        let digest = crate::store::hash_file(&output_path)?;
        let mut conn = crate::db::open(&library.db_path())?;
        let report =
            ingest::import_owned_paths(&library, &mut conn, std::slice::from_ref(&output_path))?;
        if let Some(failure) = report.failed.first() {
            return Err(Error::Media(failure.reason.clone()));
        }
        let clip_id = if let Some(asset) = report.imported.first() {
            asset.id
        } else {
            conn.query_row(
                "SELECT id FROM assets WHERE hash = ?1 OR content_hash = ?1 LIMIT 1",
                [&digest],
                |row| row.get(0),
            )?
        };

        let mut board_ids = {
            let mut statement =
                conn.prepare("SELECT board_id FROM board_items WHERE asset_id = ?1")?;
            let ids = statement
                .query_map([source.id], |row| row.get::<_, i64>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            ids
        };
        if let Some(id) = board_id {
            board_ids.push(id);
        }
        board_ids.sort_unstable();
        board_ids.dedup();
        for id in board_ids {
            crate::boards::add_to_board(&mut conn, id, &[clip_id])?;
        }
        let asset = ingest::asset_by_id(&library, &conn, clip_id)?
            .ok_or_else(|| Error::Media("the rendered clip could not be found".to_string()))?;
        Ok(ClipResult { asset })
    })();

    let _ = std::fs::remove_file(&output_path);
    if let Some(directory) = cleanup_dir {
        let _ = std::fs::remove_dir(directory);
    }
    result
}

fn snapshot_temp_path(name: &str) -> Result<PathBuf> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let directory =
        std::env::temp_dir().join(format!("burrow-snapshot-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&directory).map_err(|error| Error::io(&directory, error))?;
    Ok(directory.join(name))
}

fn finish_video_snapshot(
    library_root: PathBuf,
    source_asset_id: i64,
    board_id: Option<i64>,
    position_ms: i64,
    captured_path: PathBuf,
) -> Result<VideoSnapshot> {
    let cleanup_dir = captured_path.parent().map(PathBuf::from);
    let result = (|| {
        let library = Library::open(library_root)?;
        let digest = crate::store::hash_file(&captured_path)?;
        let mut conn = crate::db::open(&library.db_path())?;
        let report =
            ingest::import_paths(&library, &mut conn, std::slice::from_ref(&captured_path))?;
        if let Some(failure) = report.failed.first() {
            return Err(Error::Media(failure.reason.clone()));
        }

        let asset_id = if let Some(asset) = report.imported.first() {
            asset.id
        } else {
            conn.query_row(
                "SELECT id FROM assets WHERE hash = ?1 OR content_hash = ?1 LIMIT 1",
                [&digest],
                |row| row.get(0),
            )?
        };

        let mut board_ids = {
            let mut statement =
                conn.prepare("SELECT board_id FROM board_items WHERE asset_id = ?1")?;
            let ids = statement
                .query_map([source_asset_id], |row| row.get::<_, i64>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            ids
        };
        if let Some(id) = board_id {
            board_ids.push(id);
        }
        board_ids.sort_unstable();
        board_ids.dedup();
        for id in board_ids {
            crate::boards::add_to_board(&mut conn, id, &[asset_id])?;
        }

        let source_name: Option<String> = conn.query_row(
            "SELECT original_name FROM assets WHERE id=?1",
            [source_asset_id],
            |row| row.get(0),
        )?;
        let stem = crate::snapshots::safe_stem(source_name.as_deref());
        crate::snapshots::record(&library, &conn, asset_id, Some(source_asset_id), &stem, position_ms)
            .map_err(|error| Error::Media(format!("The snapshot is saved in Burrow, but its Screenshots file could not be created: {error}")))?;

        let asset = ingest::asset_by_id(&library, &conn, asset_id)?
            .ok_or_else(|| Error::Media("the captured frame could not be found".to_string()))?;
        Ok(VideoSnapshot {
            asset,
            duplicate: report.duplicates > 0,
            captured_at_ms: position_ms,
        })
    })();

    let _ = std::fs::remove_file(&captured_path);
    if let Some(directory) = cleanup_dir {
        let _ = std::fs::remove_dir(directory);
    }
    result
}

impl AppState {
    pub fn new(library: Library) -> Result<Self> {
        let existing_library = library.db_path().exists();
        let conn = crate::db::open(&library.db_path())?;
        // Preferences must never prevent the library from opening.
        if let Err(error) = crate::onboarding::initialize(&conn, existing_library) {
            eprintln!("could not initialize getting-started preferences: {error}");
        }
        Ok(Self {
            library,
            conn: Mutex::new(conn),
        })
    }
}

#[tauri::command]
pub fn onboarding_status(state: tauri::State<'_, AppState>) -> Result<crate::onboarding::Status> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::onboarding::status(&conn)
}

#[tauri::command]
pub fn update_onboarding(
    state: tauri::State<'_, AppState>,
    action: crate::onboarding::Action,
) -> Result<crate::onboarding::Status> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::onboarding::update(&conn, action)
}

#[tauri::command]
pub async fn add_onboarding_examples(state: tauri::State<'_, AppState>) -> Result<ImportReport> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let library = Library::open(root)?;
        let mut conn = crate::db::open(&library.db_path())?;
        crate::onboarding::add_examples(&library, &mut conn)
    })
    .await
    .map_err(|_| Error::Media("The example import stopped. Try again.".into()))?
}

#[tauri::command]
pub async fn import_paths(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    paths: Vec<String>,
) -> Result<ImportReport> {
    let root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        let library = Library::open(root)?;
        let mut conn = crate::db::open(&library.db_path())?;
        let paths = paths.into_iter().map(PathBuf::from).collect::<Vec<_>>();
        let report = ingest::import_paths(&library, &mut conn, &paths)?;
        for asset in &report.imported {
            allow_original_file(&app, asset)?;
        }
        Ok(report)
    })
    .await
    .map_err(|_| Error::Media("File import stopped. Try adding the files again.".into()))?
}

pub(crate) fn allow_original_file(app: &tauri::AppHandle, asset: &AssetRow) -> Result<()> {
    use tauri::Manager;
    if let Some(path) = &asset.local_path {
        app.asset_protocol_scope()
            .allow_file(path)
            .map_err(|e| Error::Media(format!("Could not access the original file: {e}")))?;
    }
    Ok(())
}

#[tauri::command]
pub fn relink_local_asset(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    asset_id: i64,
    path: String,
) -> Result<AssetRow> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    let asset = ingest::relink_local_asset(&state.library, &conn, asset_id, &PathBuf::from(path))?;
    allow_original_file(&app, &asset)?;
    Ok(asset)
}

#[tauri::command]
pub fn open_local_source(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    asset_id: i64,
) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    let asset = ingest::asset_by_id(&state.library, &conn, asset_id)?
        .ok_or_else(|| Error::Media("That item is no longer in the library.".into()))?;
    let path = asset
        .local_path
        .ok_or_else(|| Error::Media("This item has no external original.".into()))?;
    if !PathBuf::from(&path).is_file() {
        return Err(Error::Media(
            "The original file is unavailable. Connect its drive or locate the file.".into(),
        ));
    }
    app.opener()
        .open_path(path, None::<String>)
        .map_err(|e| Error::Media(e.to_string()))
}

/// Opens the folder holding a reference's file, with the file selected.
#[tauri::command]
pub async fn show_in_folder(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    asset_id: i64,
) -> Result<()> {
    use tauri_plugin_opener::OpenerExt;
    let path = {
        let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
        crate::x_library::saved_file(&state.library, &conn, asset_id)?
    };
    // Explorer can take a while to answer for a sleeping external drive.
    tauri::async_runtime::spawn_blocking(move || {
        app.opener()
            .reveal_item_in_dir(path)
            .map_err(|e| Error::Media(format!("Could not open the folder: {e}")))
    })
    .await
    .map_err(|_| Error::Media("Opening the folder stopped.".into()))?
}

#[tauri::command]
pub fn list_assets(
    state: tauri::State<'_, AppState>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Vec<AssetRow>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::list_assets(
        &state.library,
        &conn,
        limit.unwrap_or(DEFAULT_PAGE_SIZE),
        offset.unwrap_or(0),
    )
}

#[tauri::command]
pub fn search_by_color(
    state: tauri::State<'_, AppState>,
    hex: String,
    tolerance: Option<f32>,
    limit: Option<usize>,
) -> Result<Vec<ColorMatch>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::search_by_color(
        &state.library,
        &conn,
        &hex,
        tolerance.unwrap_or(DEFAULT_COLOR_TOLERANCE),
        limit.unwrap_or(DEFAULT_PAGE_SIZE as usize),
    )
}

#[tauri::command]
pub fn search_assets(
    state: tauri::State<'_, AppState>,
    query: String,
    tolerance: Option<f32>,
    limit: Option<usize>,
) -> Result<Vec<AssetRow>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::search_assets(
        &state.library,
        &conn,
        &query,
        tolerance.unwrap_or(DEFAULT_COLOR_TOLERANCE),
        limit.unwrap_or(DEFAULT_PAGE_SIZE as usize),
    )
}

#[tauri::command]
pub fn library_root(state: tauri::State<'_, AppState>) -> String {
    state.library.root().display().to_string()
}

/// Explorer-friendly tree containing downloaded X videos.
#[tauri::command]
pub async fn x_downloads_folder(state: tauri::State<'_, AppState>) -> Result<String> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || -> Result<String> {
        let library = Library::open(library_root)?;
        let conn = crate::db::open(&library.db_path())?;
        crate::x_library::organize_existing(&library, &conn)?;
        Ok(crate::x_library::root(&library).display().to_string())
    })
    .await
    .map_err(|error| Error::Media(format!("X video folder task stopped: {error}")))?
}

// --- boards ---

#[tauri::command]
pub fn list_boards(state: tauri::State<'_, AppState>) -> Result<Vec<crate::boards::Board>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::list_boards(&state.library, &conn)
}

#[tauri::command]
pub fn create_board(
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<crate::boards::Board> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::create_board(&conn, &name)
}

#[tauri::command]
pub fn rename_board(
    state: tauri::State<'_, AppState>,
    id: i64,
    name: String,
) -> Result<crate::boards::Board> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::rename_board(&conn, id, &name)
}

#[tauri::command]
pub fn reorder_boards(state: tauri::State<'_, AppState>, ids: Vec<i64>) -> Result<()> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::reorder_boards(&mut conn, &ids)
}

#[tauri::command]
pub fn delete_board(state: tauri::State<'_, AppState>, id: i64) -> Result<()> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::delete_board(&conn, id)
}

#[tauri::command]
pub fn add_to_board(
    state: tauri::State<'_, AppState>,
    board_id: i64,
    asset_ids: Vec<i64>,
) -> Result<usize> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::add_to_board(&mut conn, board_id, &asset_ids)
}

#[tauri::command]
pub fn remove_from_board(
    state: tauri::State<'_, AppState>,
    board_id: i64,
    asset_ids: Vec<i64>,
) -> Result<usize> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::remove_from_board(&mut conn, board_id, &asset_ids)
}

#[tauri::command]
pub fn list_board_assets(
    state: tauri::State<'_, AppState>,
    board_id: i64,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Vec<AssetRow>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::list_board_assets(
        &state.library,
        &conn,
        board_id,
        limit.unwrap_or(DEFAULT_PAGE_SIZE),
        offset.unwrap_or(0),
    )
}

#[tauri::command]
pub fn move_to_board(
    state: tauri::State<'_, AppState>,
    from_board: i64,
    to_board: i64,
    asset_ids: Vec<i64>,
) -> Result<usize> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    crate::boards::move_to_board(&mut conn, from_board, to_board, &asset_ids)
}

// --- notes ---

/// Writes or clears the note on one reference. Returns the stored value, which
/// is `None` when the note was blanked.
#[tauri::command]
pub fn set_note(
    state: tauri::State<'_, AppState>,
    asset_id: i64,
    note: String,
) -> Result<Option<String>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::set_note(&conn, asset_id, &note)
}

/// References whose note contains `query`.
#[tauri::command]
pub fn search_notes(
    state: tauri::State<'_, AppState>,
    query: String,
    limit: Option<i64>,
) -> Result<Vec<AssetRow>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::search_notes(
        &state.library,
        &conn,
        &query,
        limit.unwrap_or(DEFAULT_PAGE_SIZE),
    )
}

/// References that were deleted and are being kept out of future syncs.
#[tauri::command]
pub fn list_dismissed(
    state: tauri::State<'_, AppState>,
    limit: Option<i64>,
) -> Result<Vec<crate::ingest::Dismissed>> {
    let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::list_dismissed(&conn, limit.unwrap_or(DEFAULT_PAGE_SIZE))
}

/// Lets deleted references be offered again. Empty `urls` clears the whole list.
#[tauri::command]
pub fn undismiss(state: tauri::State<'_, AppState>, urls: Vec<String>) -> Result<usize> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::undismiss(&mut conn, &urls)
}

/// Permanently deletes references and their stored files.
#[tauri::command]
pub fn delete_assets(
    state: tauri::State<'_, AppState>,
    asset_ids: Vec<i64>,
) -> Result<crate::ingest::DeleteReport> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    ingest::delete_assets(&state.library, &mut conn, &asset_ids)
}

// --- X bookmark sync ---

const DEFAULT_SYNC_LIMIT: usize = 50;

/// Ceiling on a single sync, whatever the UI asks for.
///
/// "Everything" is a legitimate request, but it still has to terminate: each
/// item costs a poster fetch, so an unbounded run over a large bookmark list is
/// thousands of HTTP requests with no way to tell it has not hung.
const MAX_SYNC_LIMIT: usize = 5000;

#[derive(Debug, Clone, serde::Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    /// What was synced: "all bookmarks" or a folder name.
    pub source: String,
    /// Media items the window offered, before download.
    pub found: usize,
    pub downloaded: usize,
    pub imported: usize,
    pub duplicates: usize,
    /// Skipped because they were deleted from the library before.
    pub dismissed: usize,
    pub images: usize,
    pub videos: usize,
    /// Why the walk ended, in a sentence.
    ///
    /// Present because a count on its own cannot distinguish "that is all your
    /// bookmarks hold" from "there is more, ask for more" -- and mistaking the
    /// second for the first is what makes a working sync feel lossy.
    pub stopped_because: String,
    /// Whether asking for a larger number could return more.
    pub more_available: bool,
    /// Timeline pages read.
    pub pages: usize,
    /// Posts examined, including ones carrying no media at all.
    pub posts_scanned: usize,
    pub failed: Vec<crate::ingest::FailedImport>,
}

/// Pulls images and videos from X bookmarks into the library.
///
/// `folder` selects a single bookmark folder; omit it for every bookmark.
/// `from`/`to` are inclusive `YYYY-MM-DD` bounds.
///
/// `download` decides what "sync" means. Left off, each bookmark becomes a
/// linked reference: its poster image is stored and the video is not. That is
/// the default because the difference is not marginal -- a measured bookmark
/// ran 16KB as a poster against 171MB as a file, so downloading a whole
/// timeline costs gigabytes to get pictures the grid could already show.
/// Anything linked can be downloaded later, one tile or a selection at a time.
///
/// Network work happens off the database mutex; the lock is taken only for the
/// final ingest, so browsing stays responsive while media downloads.
#[tauri::command]
pub async fn sync_from_x(
    state: tauri::State<'_, AppState>,
    limit: Option<usize>,
    folder: Option<String>,
    from: Option<String>,
    to: Option<String>,
    // `kinds` is "all" (default), "images", or "videos".
    kinds: Option<String>,
    download: Option<bool>,
) -> Result<SyncReport> {
    let download = download.unwrap_or(false);
    let library_root = state.library.root().to_path_buf();
    let kinds = kinds.unwrap_or_else(|| "all".to_string());
    let opts = crate::xsync::FetchOptions {
        // 0 is how the UI says "everything"; it still gets a ceiling.
        limit: match limit.unwrap_or(DEFAULT_SYNC_LIMIT) {
            0 => MAX_SYNC_LIMIT,
            n => n.min(MAX_SYNC_LIMIT),
        },
        from: from.filter(|s| !s.is_empty()),
        to: to.filter(|s| !s.is_empty()),
        include_images: kinds != "videos",
        include_videos: kinds != "images",
    };
    let folder = folder.filter(|s| !s.is_empty());

    // Blocking HTTP on the async runtime would stall every other command.
    let fetched = tauri::async_runtime::spawn_blocking(move || -> Result<_> {
        let lib = crate::store::Library::open(&library_root)?;
        let session = crate::xsync::XSession::load(&lib)?;
        let client = crate::xsync::XClient::new(session)?;

        // Discover only what this run needs: the folder-list call is a wasted
        // round trip when syncing everything.
        let (source, spec, label) = match &folder {
            Some(name) => {
                let specs = client.discover(&["BookmarkFoldersSlice", "BookmarkFolderTimeline"])?;
                let folders = client.folders(&specs[0])?;
                let id = folders
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, id)| id.clone())
                    .ok_or_else(|| {
                        let names: Vec<&str> = folders.iter().map(|(n, _)| n.as_str()).collect();
                        Error::X(format!(
                            "bookmark folder {name:?} not found. Available: {names:?}"
                        ))
                    })?;
                (
                    crate::xsync::BookmarkSource::Folder(id),
                    specs[1].clone(),
                    name.clone(),
                )
            }
            None => {
                let specs = client.discover(&["Bookmarks"])?;
                (
                    crate::xsync::BookmarkSource::All,
                    specs[0].clone(),
                    "all bookmarks".to_string(),
                )
            }
        };

        let walk = client.fetch_bookmarks(&spec, &source, &opts)?;
        let items = walk.items;
        let found = items.len();
        let stats = WalkStats {
            stopped_because: walk.stop.explain().to_string(),
            more_available: walk.stop.more_available(),
            pages: walk.pages,
            posts_scanned: walk.posts_scanned,
        };
        let mut failed = Vec::new();

        if !download {
            // Link-only: fetch the poster for each item and nothing else.
            let mut links = Vec::with_capacity(items.len());
            for item in &items {
                match client.fetch_thumbnail(item) {
                    Ok(thumbnail) => links.push(crate::ingest::PendingLink {
                        page_url: item.tweet_url.clone(),
                        media_url: item.media_url.clone(),
                        kind: match item.kind {
                            crate::xsync::BookmarkKind::Video => crate::ingest::MediaKind::Video,
                            crate::xsync::BookmarkKind::Image => crate::ingest::MediaKind::Image,
                        },
                        title: Some(describe_post(item)),
                        posted_at: (!item.date.is_empty()).then(|| item.date.clone()),
                        x_bookmark_sort_index: item.bookmark_sort_index.clone(),
                        video_variants_json: (!item.video_qualities.is_empty())
                            .then(|| serde_json::to_string(&item.video_qualities).ok())
                            .flatten(),
                        thumbnail,
                    }),
                    Err(e) => failed.push(crate::ingest::FailedImport {
                        path: item.tweet_url.clone(),
                        reason: e.to_string(),
                    }),
                }
            }
            return Ok(Fetched::Links {
                label,
                found,
                links,
                failed,
                stats,
            });
        }

        // Staged outside the library so a failed run leaves no half-imported
        // blobs behind; ingest copies what it accepts.
        let staging = std::env::temp_dir().join(format!("burrow-xsync-{}", std::process::id()));
        std::fs::create_dir_all(&staging).map_err(|e| Error::io(&staging, e))?;

        let mut downloaded = Vec::new();
        for item in &items {
            match client.download(item, &staging) {
                Ok(path) => downloaded.push(FromX {
                    path,
                    page_url: item.tweet_url.clone(),
                    media_url: item.media_url.clone(),
                    posted_at: (!item.date.is_empty()).then(|| item.date.clone()),
                    x_bookmark_sort_index: item.bookmark_sort_index.clone(),
                }),
                Err(e) => failed.push(crate::ingest::FailedImport {
                    path: item.tweet_url.clone(),
                    reason: e.to_string(),
                }),
            }
        }
        Ok(Fetched::Files {
            label,
            found,
            downloaded,
            failed,
            staging,
            stats,
        })
    })
    .await
    .map_err(|e| Error::X(format!("sync task panicked: {e}")))??;

    match fetched {
        Fetched::Links {
            label,
            found,
            links,
            mut failed,
            stats,
        } => {
            let offered = links.len();
            let mut report = {
                let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
                ingest::import_links(&state.library, &mut conn, links)?
            };
            let images = count_images(&report.imported);
            failed.append(&mut report.failed);
            Ok(SyncReport {
                source: label,
                found,
                // Posters, not media. Naming it "downloaded" would overstate
                // what just landed on disk by three orders of magnitude.
                downloaded: offered,
                imported: report.imported.len(),
                duplicates: report.duplicates,
                dismissed: report.dismissed,
                images,
                videos: report.imported.len() - images,
                stopped_because: stats.stopped_because,
                more_available: stats.more_available,
                pages: stats.pages,
                posts_scanned: stats.posts_scanned,
                failed,
            })
        }
        Fetched::Files {
            label,
            found,
            downloaded,
            mut failed,
            staging,
            stats,
        } => {
            let files: Vec<std::path::PathBuf> =
                downloaded.iter().map(|d| d.path.clone()).collect();
            let mut report = {
                let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
                ingest::import_owned_paths(&state.library, &mut conn, &files)?
            };

            // Record where each one came from, so a tile can lead back to the
            // post -- and so a later link-mode sync recognises it as already
            // held. Without `remote_url` the same bookmark comes back as a
            // second, linked copy of a file that is already on disk.
            {
                let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
                let mut stmt = conn.prepare(
                    "UPDATE assets
                         SET source_url = ?1, remote_url = ?2, posted_at = ?3,
                             x_bookmark_sort_index = ?4
                         WHERE id = ?5",
                )?;
                for asset in &report.imported {
                    let name = asset.original_name.clone().unwrap_or_default();
                    if let Some(d) = downloaded.iter().find(|d| {
                        d.path
                            .file_name()
                            .map(|f| f.to_string_lossy() == name.as_str())
                            == Some(true)
                    }) {
                        stmt.execute(rusqlite::params![
                            d.page_url,
                            d.media_url,
                            d.posted_at,
                            d.x_bookmark_sort_index,
                            asset.id
                        ])?;
                    }
                }
                // Metadata above is what gives the Explorer tree its date and
                // account folders. Existing and newly downloaded X videos are
                // linked into that tree without copying their bytes.
                crate::x_library::organize_existing(&state.library, &conn)?;
            }

            // Staging is pure scratch once ingest has copied what it wants.
            let _ = std::fs::remove_dir_all(&staging);

            let images = count_images(&report.imported);
            failed.append(&mut report.failed);
            Ok(SyncReport {
                source: label,
                found,
                downloaded: files.len(),
                imported: report.imported.len(),
                duplicates: report.duplicates,
                dismissed: report.dismissed,
                images,
                videos: report.imported.len() - images,
                stopped_because: stats.stopped_because,
                more_available: stats.more_available,
                pages: stats.pages,
                posts_scanned: stats.posts_scanned,
                failed,
            })
        }
    }
}

/// One downloaded bookmark and the two URLs that identify it.
struct FromX {
    path: std::path::PathBuf,
    /// The post, for leading a tile back to where it came from.
    page_url: String,
    /// The media file, which is what dedup and tombstones key on.
    media_url: String,
    posted_at: Option<String>,
    x_bookmark_sort_index: Option<String>,
}

/// How far the bookmark walk got, carried through to the report.
struct WalkStats {
    stopped_because: String,
    more_available: bool,
    pages: usize,
    posts_scanned: usize,
}

/// What the blocking half of a sync produced.
enum Fetched {
    Links {
        label: String,
        found: usize,
        links: Vec<crate::ingest::PendingLink>,
        failed: Vec<crate::ingest::FailedImport>,
        stats: WalkStats,
    },
    Files {
        label: String,
        found: usize,
        downloaded: Vec<FromX>,
        failed: Vec<crate::ingest::FailedImport>,
        staging: std::path::PathBuf,
        stats: WalkStats,
    },
}

fn count_images(assets: &[AssetRow]) -> usize {
    assets
        .iter()
        .filter(|a| a.kind == crate::ingest::MediaKind::Image)
        .count()
}

/// A one-line label for a post, used as the reference's name.
fn describe_post(item: &crate::xsync::BookmarkMedia) -> String {
    let text = item.text.replace(['\n', '\r'], " ");
    let text = text.trim();
    if text.is_empty() {
        return format!("@{}", item.author);
    }
    // Truncated on a character boundary; a byte slice would panic on the first
    // emoji, which X posts are not short of.
    let short: String = text.chars().take(70).collect();
    if short.chars().count() < text.chars().count() {
        format!("@{} — {}…", item.author, short.trim_end())
    } else {
        format!("@{} — {short}", item.author)
    }
}

/// Adds references from pasted URLs, fetching only a preview image.
///
/// X post links read the public embed endpoint; everything else is resolved
/// from its OpenGraph tags. Neither needs the X session, so this works before
/// the account is connected -- see [`crate::link`].
///
/// A Behance project link stands for everything in the project, so it becomes
/// one reference per image or video -- see [`crate::behance`].
#[tauri::command]
pub async fn add_links(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    urls: Vec<String>,
) -> Result<ImportReport> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || -> Result<ImportReport> {
        let mut links = Vec::new();
        let mut failed = Vec::new();
        for url in urls {
            let url = url.trim().to_string();
            if url.is_empty() {
                continue;
            }
            let project = reqwest::Url::parse(&url)
                .ok()
                .filter(|link| crate::behance::project_id(link).is_some());
            if let Some(project) = project {
                match read_behance_project(&app, &project) {
                    Ok((mut found, mut skipped)) => {
                        links.append(&mut found);
                        failed.append(&mut skipped);
                    }
                    Err(e) => failed.push(crate::ingest::FailedImport {
                        path: url,
                        reason: e.to_string(),
                    }),
                }
                continue;
            }
            match crate::link::resolve(&url) {
                Ok(r) => links.push(crate::ingest::PendingLink {
                    page_url: r.page_url,
                    media_url: r.media_url,
                    kind: r.kind,
                    title: r.title,
                    posted_at: r.posted_at,
                    x_bookmark_sort_index: None,
                    video_variants_json: None,
                    thumbnail: r.thumbnail,
                }),
                Err(e) => failed.push(crate::ingest::FailedImport {
                    path: url,
                    reason: e.to_string(),
                }),
            }
        }
        // Thumbnail decode, WebP encoding, palette extraction, filesystem
        // writes and SQLite work are all blocking. Keeping them inside this
        // closure prevents a large artwork image from occupying Tauri's
        // async command worker and making the rest of the app feel frozen.
        let library = Library::open(library_root)?;
        let mut conn = crate::db::open(&library.db_path())?;
        let mut report = ingest::import_links(&library, &mut conn, links)?;
        crate::behance::save_originals(&library, &mut conn, &mut report, crate::link::download_to)?;
        failed.append(&mut report.failed);
        report.failed = failed;
        Ok(report)
    })
    .await
    .map_err(|e| Error::Link(format!("link import panicked: {e}")))?
}

type BehanceMedia = (
    Vec<crate::ingest::PendingLink>,
    Vec<crate::ingest::FailedImport>,
);

#[cfg(desktop)]
fn read_behance_project(app: &tauri::AppHandle, project: &reqwest::Url) -> Result<BehanceMedia> {
    crate::behance::pending_links(crate::behance::window::read_project(app, project)?)
}

/// Downloads the media behind linked references.
///
/// Emits a `download-progress` event per item so a long run over a selection
/// reports which one it is on rather than freezing the UI.
///
/// The complete blocking lifetime—including the HTTP clients—is kept inside a
/// dedicated worker. This avoids dropping reqwest's internal runtime from an
/// async context while also keeping downloads, probing and thumbnail work off
/// Tauri's IPC/UI path.
#[tauri::command]
pub async fn download_assets(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    asset_ids: Vec<i64>,
) -> Result<crate::ingest::DownloadReport> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Emitter;

        let library = Library::open(library_root)?;
        let mut conn = crate::db::open(&library.db_path())?;
        // One client for X media, one for everything else. Handing a non-X URL
        // to the cookie-bearing client would send the session to a stranger.
        let x = crate::xsync::XSession::load(&library)
            .ok()
            .and_then(|session| crate::xsync::XClient::new(session).ok());
        let progress_app = app.clone();
        // Keep the human post URL alongside expiring Instagram CDN URLs. No
        // database lock is held while the extractor or download is running.
        let mut instagram_sources = std::collections::HashMap::new();
        let mut vimeo_sources = std::collections::HashMap::new();
        for id in &asset_ids {
            if let Some(asset) = ingest::asset_by_id(&library, &conn, *id)? {
                if let (Some(page), Some(remote)) = (asset.source_url, asset.remote_url) {
                    if reqwest::Url::parse(&page)
                        .ok()
                        .is_some_and(|url| crate::vimeo::is_page(&url))
                    {
                        vimeo_sources.insert(remote, page);
                        continue;
                    }
                    if reqwest::Url::parse(&page)
                        .ok()
                        .is_some_and(|url| crate::instagram::canonical_url(&url).is_ok())
                    {
                        instagram_sources.insert(remote, page);
                    }
                }
            }
        }

        let report = ingest::download_assets(
            &library,
            &mut conn,
            &asset_ids,
            |url, dest| match (&x, crate::xsync::is_x_media(url)) {
                (Some(client), true) => client.stream_to(url, dest),
                _ if instagram_sources.contains_key(url) => {
                    crate::instagram::download_to(&instagram_sources[url], url, dest)
                }
                _ if vimeo_sources.contains_key(url) => {
                    crate::vimeo::download_to(&vimeo_sources[url], url, dest)
                }
                _ => crate::link::download_to(url, dest),
            },
            |id, done, total| {
                let _ = progress_app.emit("download-progress", (id, done, total));
            },
        )?;
        for asset in &report.downloaded {
            crate::x_library::organize_asset(&library, &conn, asset.id)?;
        }
        Ok(report)
    })
    .await
    .map_err(|e| Error::Link(format!("download worker stopped unexpectedly: {e}")))?
}

/// Captures the frame currently under the playhead and imports it as a PNG.
///
/// The frame is decoded from the video itself rather than from the screen, so
/// player controls, the cursor, and other windows can never appear in it. The
/// resulting image inherits every board the source video belongs to, plus the
/// board currently being viewed when one was supplied.
#[tauri::command]
pub async fn capture_video_frame(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    asset_id: i64,
    position_ms: i64,
    board_id: Option<i64>,
) -> Result<VideoSnapshot> {
    let library_root = state.library.root().to_path_buf();
    let source = {
        let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
        ingest::asset_by_id(&state.library, &conn, asset_id)?
            .ok_or_else(|| Error::Media("that video is no longer in the library".to_string()))?
    };
    if source.kind != MediaKind::Video {
        return Err(Error::Media(
            "only videos can produce a snapshot".to_string(),
        ));
    }
    if source.state != AssetState::Local {
        return Err(Error::Media(
            "download this video before taking a snapshot".to_string(),
        ));
    }

    // Seeking exactly to duration commonly lands after the final decodable
    // frame. Keep the request inside the clip, but preserve zero for streams
    // whose duration was unavailable.
    let captured_at_ms = match source.duration_ms {
        Some(duration) if duration > 0 => position_ms.clamp(0, duration.saturating_sub(1)),
        _ => position_ms.max(0),
    };
    let capture_name = snapshot_name(source.original_name.as_deref(), captured_at_ms);
    let video_path = PathBuf::from(&source.blob_path);

    let capture_path = {
        let _ = app;
        tauri::async_runtime::spawn_blocking(move || -> Result<PathBuf> {
            let png = crate::video::extract_frame_at(&video_path, captured_at_ms)?;
            let output_path = snapshot_temp_path(&capture_name)?;
            if let Err(error) = std::fs::write(&output_path, png) {
                if let Some(directory) = output_path.parent() {
                    let _ = std::fs::remove_dir(directory);
                }
                return Err(Error::io(&output_path, error));
            }
            Ok(output_path)
        })
        .await
        .map_err(|error| Error::Media(format!("snapshot worker stopped unexpectedly: {error}")))??
    };

    tauri::async_runtime::spawn_blocking(move || {
        finish_video_snapshot(
            library_root,
            asset_id,
            board_id,
            captured_at_ms,
            capture_path,
        )
    })
    .await
    .map_err(|error| Error::Media(format!("snapshot import stopped unexpectedly: {error}")))?
}

/// Imports a frame already decoded by the in-app video element.
///
/// This is the linked-video path: the webview has the current X frame in
/// memory, so saving that one PNG avoids downloading a potentially huge video
/// merely to ask FFmpeg for bytes the player has already decoded.
#[tauri::command]
pub async fn capture_rendered_video_frame(
    state: tauri::State<'_, AppState>,
    asset_id: i64,
    position_ms: i64,
    board_id: Option<i64>,
    png_bytes: Vec<u8>,
) -> Result<VideoSnapshot> {
    const MAX_RENDERED_FRAME_BYTES: usize = 64 * 1024 * 1024;
    if png_bytes.is_empty() || png_bytes.len() > MAX_RENDERED_FRAME_BYTES {
        return Err(Error::Media(
            "the decoded snapshot was empty or unexpectedly large".to_string(),
        ));
    }

    let library_root = state.library.root().to_path_buf();
    let source = {
        let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
        ingest::asset_by_id(&state.library, &conn, asset_id)?
            .ok_or_else(|| Error::Media("that video is no longer in the library".to_string()))?
    };
    if source.kind != MediaKind::Video {
        return Err(Error::Media(
            "only videos can produce a snapshot".to_string(),
        ));
    }
    let captured_at_ms = position_ms.max(0);
    let capture_name = snapshot_name(source.original_name.as_deref(), captured_at_ms);

    tauri::async_runtime::spawn_blocking(move || {
        let capture_path = snapshot_temp_path(&capture_name)?;
        if let Err(error) = std::fs::write(&capture_path, png_bytes) {
            if let Some(directory) = capture_path.parent() {
                let _ = std::fs::remove_dir(directory);
            }
            return Err(Error::io(&capture_path, error));
        }
        finish_video_snapshot(
            library_root,
            asset_id,
            board_id,
            captured_at_ms,
            capture_path,
        )
    })
    .await
    .map_err(|error| Error::Media(format!("snapshot import stopped unexpectedly: {error}")))?
}

/// Saves a non-destructive in/out range for a linked X or Instagram video.
///
/// Only the source thumbnail and timing metadata are stored. Playback keeps
/// using the source asset through Burrow's bounded range proxy, so creating a
/// clip neither downloads nor duplicates the original video.
#[tauri::command]
pub fn create_virtual_clip(
    state: tauri::State<'_, AppState>,
    asset_id: i64,
    start_ms: i64,
    end_ms: i64,
    name: Option<String>,
    board_id: Option<i64>,
    quality_url: Option<String>,
) -> Result<ClipResult> {
    let mut conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
    create_virtual_clip_record(
        &state.library,
        &mut conn,
        asset_id,
        start_ms,
        end_ms,
        name.as_deref(),
        board_id,
        quality_url.as_deref(),
    )
}

/// Renders a standalone MP4 from a local video's in/out range.
#[tauri::command]
pub async fn render_video_clip(
    state: tauri::State<'_, AppState>,
    asset_id: i64,
    start_ms: i64,
    end_ms: i64,
    name: Option<String>,
    board_id: Option<i64>,
    precise: bool,
) -> Result<ClipResult> {
    let source = {
        let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
        ingest::asset_by_id(&state.library, &conn, asset_id)?
            .ok_or_else(|| Error::Media("that video is no longer in the library".to_string()))?
    };
    if source.kind != MediaKind::Video || source.state != AssetState::Local {
        return Err(Error::Media(
            "downloaded clips can only be rendered from local videos".to_string(),
        ));
    }
    if start_ms < 0 || end_ms <= start_ms || end_ms - start_ms < 10 {
        return Err(Error::Media(
            "choose an end point after the start point".to_string(),
        ));
    }
    if source
        .duration_ms
        .is_some_and(|duration| end_ms > duration + 50)
    {
        return Err(Error::Media(
            "the clip end is past the end of the source video".to_string(),
        ));
    }
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        render_local_clip_record(
            library_root,
            source,
            start_ms,
            end_ms,
            name,
            board_id,
            precise,
        )
    })
    .await
    .map_err(|error| Error::Media(format!("clip worker stopped unexpectedly: {error}")))?
}

/// Available MP4 encodes for a linked X video, best quality first.
#[tauri::command]
pub async fn x_video_qualities(
    state: tauri::State<'_, AppState>,
    asset_id: i64,
) -> Result<Vec<crate::xsync::XVideoQuality>> {
    let (source_url, remote_url, stored_variants) = {
        let conn = state.conn.lock().map_err(|_| Error::Poisoned)?;
        conn.query_row(
            "SELECT COALESCE(a.source_url, source.source_url),
                    COALESCE(a.remote_url, source.remote_url),
                    COALESCE(a.video_variants_json, source.video_variants_json)
               FROM assets a
               LEFT JOIN assets source ON source.id = a.clip_source_asset_id
              WHERE a.id = ?1 AND a.state = 'linked' AND a.kind = 'video'",
            [asset_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .map_err(|_| Error::Media("that linked X video is no longer available".to_string()))?
    };
    if let Some(json) = stored_variants {
        if let Ok(variants) = serde_json::from_str::<Vec<crate::xsync::XVideoQuality>>(&json) {
            if !variants.is_empty() {
                return Ok(variants);
            }
        }
    }
    let status_id = source_url
        .split("/status/")
        .nth(1)
        .and_then(|tail| tail.split(['/', '?', '#']).next())
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or_else(|| Error::Media("this reference has no readable X post id".to_string()))?
        .to_string();
    tauri::async_runtime::spawn_blocking(move || {
        crate::xsync::public_video_qualities(&status_id, &remote_url)
    })
    .await
    .map_err(|error| {
        Error::X(format!(
            "video quality lookup stopped unexpectedly: {error}"
        ))
    })?
}

/// Bookmark folder names, so the UI can offer them instead of hardcoding one.
#[tauri::command]
pub async fn x_folders(state: tauri::State<'_, AppState>) -> Result<Vec<String>> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<String>> {
        let lib = crate::store::Library::open(&library_root)?;
        let client = crate::xsync::XClient::new(crate::xsync::XSession::load(&lib)?)?;
        let specs = client.discover(&["BookmarkFoldersSlice"])?;
        Ok(client
            .folders(&specs[0])?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    })
    .await
    .map_err(|e| Error::X(format!("folder lookup panicked: {e}")))?
}

/// Whether a stored X session exists and still works.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct XStatus {
    pub connected: bool,
    pub has_session: bool,
    /// Human-readable reason when `connected` is false.
    pub detail: String,
}

/// Saves pasted cookies, then immediately proves they work.
///
/// Verifying here rather than on the next sync means a bad paste is caught
/// while the user is still looking at the field they pasted into.
#[tauri::command]
pub async fn save_x_session(
    state: tauri::State<'_, AppState>,
    auth_token: String,
    ct0: String,
) -> Result<XStatus> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || -> Result<XStatus> {
        let lib = crate::store::Library::open(&library_root)?;
        crate::xsync::XSession::save(&lib, &auth_token, &ct0)?;
        Ok(check_session(&lib))
    })
    .await
    .map_err(|e| Error::X(format!("save task panicked: {e}")))?
}

#[tauri::command]
pub async fn x_status(state: tauri::State<'_, AppState>) -> Result<XStatus> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || -> Result<XStatus> {
        let lib = crate::store::Library::open(&library_root)?;
        Ok(check_session(&lib))
    })
    .await
    .map_err(|e| Error::X(format!("status task panicked: {e}")))?
}

#[tauri::command]
pub async fn clear_x_session(state: tauri::State<'_, AppState>) -> Result<XStatus> {
    let library_root = state.library.root().to_path_buf();
    tauri::async_runtime::spawn_blocking(move || -> Result<XStatus> {
        let lib = crate::store::Library::open(&library_root)?;
        crate::xsync::XSession::clear(&lib)?;
        Ok(check_session(&lib))
    })
    .await
    .map_err(|e| Error::X(format!("clear task panicked: {e}")))?
}

/// One authenticated call, so "connected" means it actually works rather than
/// "a file exists".
fn check_session(lib: &crate::store::Library) -> XStatus {
    let session = match crate::xsync::XSession::load(lib) {
        Ok(s) => s,
        Err(e) => {
            return XStatus {
                connected: false,
                has_session: false,
                detail: e.to_string(),
            }
        }
    };
    let client = match crate::xsync::XClient::new(session) {
        Ok(c) => c,
        Err(e) => {
            return XStatus {
                connected: false,
                has_session: true,
                detail: e.to_string(),
            }
        }
    };
    // Probe with the same operation a default sync uses, NOT the folder list.
    // Bookmark folders are a Premium feature and can return "User is not
    // authorized to use bookmark collections" on an account whose plain
    // bookmarks read perfectly well -- reporting that as "not connected" would
    // disable syncing over a capability syncing does not need.
    let probe = client.discover(&["Bookmarks"]).and_then(|specs| {
        client.fetch_bookmarks(
            &specs[0],
            &crate::xsync::BookmarkSource::All,
            &crate::xsync::FetchOptions {
                limit: 1,
                ..Default::default()
            },
        )
    });

    match probe {
        Ok(_) => XStatus {
            connected: true,
            has_session: true,
            detail: "signed in, bookmarks readable".to_string(),
        },
        Err(e) => XStatus {
            connected: false,
            has_session: true,
            detail: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_is_imported_and_inherits_the_video_board() {
        let root = std::env::temp_dir().join(format!(
            "burrow-snapshot-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let library = Library::open(&root).unwrap();
        let mut conn = crate::db::open(&library.db_path()).unwrap();
        conn.execute(
            "INSERT INTO assets
                (hash, kind, duration_ms, ext, mime, width, height, bytes,
                 original_name, imported_at, state, content_hash)
             VALUES (?1, 'video', 5000, 'mp4', 'video/mp4', 320, 240, 10,
                     'clip.mp4', 1, 'local', ?1)",
            ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
        )
        .unwrap();
        let source_id = conn.last_insert_rowid();
        let board = crate::boards::create_board(&conn, "Frames").unwrap();
        crate::boards::add_to_board(&mut conn, board.id, &[source_id]).unwrap();
        drop(conn);

        let capture_dir = root.join("temporary-capture");
        std::fs::create_dir(&capture_dir).unwrap();
        let capture_path = capture_dir.join(snapshot_name(Some("clip.mp4"), 1_234));
        image::RgbaImage::from_pixel(24, 16, image::Rgba([12, 34, 56, 255]))
            .save(&capture_path)
            .unwrap();

        let saved = finish_video_snapshot(root.clone(), source_id, None, 1_234, capture_path)
            .expect("save snapshot");
        assert!(!saved.duplicate);
        assert_eq!(saved.asset.kind, MediaKind::Image);
        assert_eq!(
            saved.asset.original_name.as_deref(),
            Some("clip - 00-00-01.234.png")
        );

        let conn = crate::db::open(&library.db_path()).unwrap();
        let board_assets =
            crate::boards::list_board_assets(&library, &conn, board.id, 10, 0).unwrap();
        assert!(board_assets.iter().any(|asset| asset.id == saved.asset.id));
        assert!(crate::snapshots::root(&library)
            .join("clip - 00-00-01.234.png")
            .is_file());
        let provenance: (i64, i64) = conn
            .query_row(
                "SELECT source_asset_id, position_ms FROM video_snapshots WHERE asset_id=?1",
                [saved.asset.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(provenance, (source_id, 1234));
        drop(conn);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_rendered_snapshot_does_not_require_downloaded_video_bytes() {
        let root = std::env::temp_dir().join(format!(
            "burrow-linked-snapshot-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let library = Library::open(&root).unwrap();
        let conn = crate::db::open(&library.db_path()).unwrap();
        conn.execute(
            "INSERT INTO assets
                (hash, kind, duration_ms, ext, mime, width, height, bytes,
                 original_name, imported_at, state, remote_url, source_url)
             VALUES (?1, 'video', 5000, 'mp4', 'video/mp4', 320, 240, 0,
                     'x-stream.mp4', 1, 'linked', ?2, ?3)",
            rusqlite::params![
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "https://video.twimg.com/example.mp4",
                "https://x.com/example/status/123"
            ],
        )
        .unwrap();
        let source_id = conn.last_insert_rowid();
        drop(conn);

        let capture_dir = root.join("temporary-linked-capture");
        std::fs::create_dir(&capture_dir).unwrap();
        let capture_path = capture_dir.join(snapshot_name(Some("x-stream.mp4"), 2_000));
        image::RgbaImage::from_pixel(24, 16, image::Rgba([90, 80, 70, 255]))
            .save(&capture_path)
            .unwrap();

        let saved = finish_video_snapshot(root.clone(), source_id, None, 2_000, capture_path)
            .expect("save rendered snapshot");
        assert_eq!(saved.asset.kind, MediaKind::Image);
        assert_eq!(saved.asset.state, AssetState::Local);
        assert!(PathBuf::from(&saved.asset.blob_path).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_virtual_clip_stores_only_a_range_and_inherits_the_source_board() {
        let root = std::env::temp_dir().join(format!(
            "burrow-virtual-clip-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let library = Library::open(&root).unwrap();
        let mut conn = crate::db::open(&library.db_path()).unwrap();
        let source_hash = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        conn.execute(
            "INSERT INTO assets
                (hash, kind, duration_ms, ext, mime, width, height, bytes,
                 original_name, imported_at, state, remote_url, source_url)
             VALUES (?1, 'video', 10000, 'mp4', 'video/mp4', 1280, 720, 0,
                     'source.mp4', 1, 'linked', ?2, ?3)",
            rusqlite::params![
                source_hash,
                "https://video.twimg.com/example/source.mp4",
                "https://x.com/example/status/456"
            ],
        )
        .unwrap();
        let source_id = conn.last_insert_rowid();
        library
            .write_if_absent(&library.thumb_path(source_hash), b"poster")
            .unwrap();
        let board = crate::boards::create_board(&conn, "Cuts").unwrap();
        crate::boards::add_to_board(&mut conn, board.id, &[source_id]).unwrap();

        let created = create_virtual_clip_record(
            &library,
            &mut conn,
            source_id,
            1_250,
            4_750,
            Some("Opening beat"),
            None,
            Some("https://video.twimg.com/example/720p.mp4"),
        )
        .expect("create virtual clip");
        assert_eq!(created.asset.state, AssetState::Linked);
        assert_eq!(created.asset.duration_ms, Some(3_500));
        assert_eq!(created.asset.clip_source_asset_id, Some(source_id));
        assert_eq!(created.asset.clip_start_ms, Some(1_250));
        assert_eq!(created.asset.clip_end_ms, Some(4_750));
        assert_eq!(created.asset.remote_url, None);
        assert_eq!(created.asset.bytes, 0);
        assert!(PathBuf::from(&created.asset.thumb_path).is_file());
        let board_assets =
            crate::boards::list_board_assets(&library, &conn, board.id, 10, 0).unwrap();
        assert!(board_assets
            .iter()
            .any(|asset| asset.id == created.asset.id));

        let deleted = ingest::delete_assets(&library, &mut conn, &[created.asset.id]).unwrap();
        assert_eq!(deleted.deleted, 1);
        assert_eq!(
            deleted.dismissed, 0,
            "deleting a clip must not dismiss its source"
        );
        assert!(ingest::asset_by_id(&library, &conn, source_id)
            .unwrap()
            .is_some());

        // Vimeo clips resolve their source's adaptive format without storing
        // another independent expiring media URL on the clip.
        conn.execute(
            "UPDATE assets SET source_url='https://vimeo.com/769881316',
            remote_url='https://skyfire.vimeocdn.com/master.m3u8' WHERE id=?1",
            [source_id],
        )
        .unwrap();
        let vimeo = create_virtual_clip_record(
            &library,
            &mut conn,
            source_id,
            0,
            10_000,
            Some("Vimeo full range"),
            None,
            None,
        )
        .unwrap();
        assert!(vimeo.asset.adaptive_stream);
        assert!(vimeo.asset.remote_url.is_none());
        assert!(
            crate::boards::list_board_assets(&library, &conn, board.id, 10, 0)
                .unwrap()
                .iter()
                .any(|a| a.id == vimeo.asset.id && a.adaptive_stream)
        );
        assert!(create_virtual_clip_record(
            &library,
            &mut conn,
            source_id,
            0,
            1000,
            None,
            None,
            Some("https://video.twimg.com/override.mp4")
        )
        .is_err());
        ingest::delete_assets(&library, &mut conn, &[vimeo.asset.id]).unwrap();

        // Instagram uses the same virtual-range workflow and board inheritance,
        // but never accepts an arbitrary quality URL through the command.
        conn.execute(
            "UPDATE assets SET source_url='https://www.instagram.com/reel/abc/',
                      remote_url='https://video.fbcdn.net/source.mp4' WHERE id=?1",
            [source_id],
        )
        .unwrap();
        assert!(create_virtual_clip_record(
            &library,
            &mut conn,
            source_id,
            0,
            1000,
            None,
            None,
            Some("https://video.twimg.com/override.mp4")
        )
        .is_err());
        let second = create_virtual_clip_record(
            &library,
            &mut conn,
            source_id,
            5_000,
            8_000,
            Some("Closing beat"),
            None,
            None,
        )
        .expect("create second virtual clip");
        let second_thumb = PathBuf::from(&second.asset.thumb_path);
        let deleted_source = ingest::delete_assets(&library, &mut conn, &[source_id]).unwrap();
        assert_eq!(
            deleted_source.deleted, 2,
            "source and dependent clip should be deleted"
        );
        assert_eq!(deleted_source.dismissed, 1);
        assert!(ingest::asset_by_id(&library, &conn, second.asset.id)
            .unwrap()
            .is_none());
        assert!(
            !second_thumb.exists(),
            "dependent clip thumbnail should be removed"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn snapshot_names_are_windows_safe() {
        assert_eq!(
            snapshot_name(Some("a<b>:c?.mp4"), 3_661_007),
            "a_b__c_ - 01-01-01.007.png"
        );
    }
}
