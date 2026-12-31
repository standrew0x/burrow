pub mod behance;
pub mod boards;
pub mod color;
pub mod commands;
pub mod db;
pub mod error;
pub mod image_ops;
pub mod ingest;
pub mod instagram;
pub mod link;
pub mod media_extractor;
pub mod onboarding;
pub mod openboard;
pub mod show;
pub mod snapshots;
pub mod store;
pub mod video;
pub mod vimeo;
pub mod x_library;
pub mod x_stream;
pub mod xsync;

use commands::AppState;
use store::Library;

/// Brings the window forward, and lets it know about a reference to show.
#[cfg(windows)]
fn show_again(app: &tauri::AppHandle, request: Option<String>) {
    use tauri::{Emitter, Manager};
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if request.is_some() {
        if let Ok(mut pending) = app.state::<show::Pending>().0.lock() {
            *pending = request;
        }
        let _ = app.emit_to("main", show::EVENT, ());
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let request = show::requested(std::env::args());
    // A second start on the same library brings the open window forward.
    #[cfg(windows)]
    let first = match Library::default_root() {
        Ok(root) => match show::claim(&root, request.as_deref()) {
            Some(first) => Some(first),
            None => return,
        },
        Err(_) => None,
    };

    tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("burrowstream", |context, request, responder| {
            // The Behance window shows a web page, which has no business
            // reading the library's videos.
            if context.webview_label() != "main" {
                return responder.respond(crate::x_stream::refused());
            }
            let app = context.app_handle().clone();
            std::thread::spawn(move || responder.respond(crate::x_stream::handle(app, request)));
        })
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            use tauri::Manager;

            let root = Library::default_root().expect("no local app data directory");
            let library = Library::open(&root)?;
            let state = AppState::new(library)?;
            if let Ok(conn) = state.conn.lock() {
                if let Err(error) = crate::snapshots::organize_existing(&state.library, &conn) {
                    eprintln!("could not organise existing video snapshots: {error}");
                }
                if let Err(error) = crate::x_library::organize_existing(&state.library, &conn) {
                    eprintln!("could not organise existing X videos: {error}");
                }
            }
            app.manage(state);
            app.manage(show::Pending(std::sync::Mutex::new(request)));
            #[cfg(windows)]
            if let Some(first) = first {
                let app = app.handle().clone();
                first.listen(move |request| show_again(&app, request));
            }
            crate::openboard::keep_linked(root.clone());

            let thumbs = root.join("thumbs");
            let blobs = root.join("blobs");

            // Prefer the ffmpeg shipped in the bundle so video import works on
            // a machine that has never heard of ffmpeg. Falls back to PATH,
            // which is what `tauri dev` and the CLI examples use.
            #[cfg(desktop)]
            {
                if let Ok(dir) = app
                    .path()
                    .resolve("ffmpeg", tauri::path::BaseDirectory::Resource)
                {
                    crate::video::use_bundled_dir(dir);
                }
                if let Ok(dir) = app
                    .path()
                    .resolve("yt-dlp", tauri::path::BaseDirectory::Resource)
                {
                    crate::instagram::use_bundled_dir(dir);
                }
            }

            // The static scope in tauri.conf.json covers $APPLOCALDATA, which is
            // where the library normally lives. A library relocated with
            // BURROW_LIBRARY falls outside it, and the failure is silent and
            // total: every request is refused, so the whole grid renders as
            // broken images with nothing in the console to explain it.
            //
            // Only these two directories are added, never the library root --
            // the root also holds x_session.json, and the asset protocol is
            // reachable from page scripts.
            let scope = app.asset_protocol_scope();
            for dir in [&thumbs, &blobs] {
                if let Err(e) = scope.allow_directory(dir, true) {
                    eprintln!("could not grant asset access to {}: {e}", dir.display());
                }
            }
            // Grant registered originals individually; never entire drives.
            {
                let state = app.state::<AppState>();
                let conn = state
                    .conn
                    .lock()
                    .map_err(|_| "library database lock failed")?;
                let mut statement =
                    conn.prepare("SELECT local_path FROM assets WHERE local_path IS NOT NULL")?;
                for path in statement.query_map([], |row| row.get::<_, String>(0))? {
                    if let Err(error) = scope.allow_file(path?) {
                        eprintln!("could not grant original file access: {error}");
                    }
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::onboarding_status,
            commands::update_onboarding,
            commands::add_onboarding_examples,
            commands::openboard_status,
            commands::openboard_open,
            commands::openboard_pair,
            commands::openboard_boards,
            commands::openboard_disconnect,
            commands::openboard_send,
            commands::take_show_request,
            commands::import_paths,
            commands::relink_local_asset,
            commands::open_local_source,
            commands::show_in_folder,
            commands::add_links,
            commands::download_assets,
            commands::capture_video_frame,
            commands::capture_rendered_video_frame,
            commands::create_virtual_clip,
            commands::render_video_clip,
            commands::x_video_qualities,
            commands::list_assets,
            commands::search_by_color,
            commands::search_assets,
            commands::library_root,
            commands::x_downloads_folder,
            commands::list_boards,
            commands::create_board,
            commands::rename_board,
            commands::reorder_boards,
            commands::delete_board,
            commands::add_to_board,
            commands::remove_from_board,
            commands::list_board_assets,
            commands::move_to_board,
            commands::delete_assets,
            commands::set_note,
            commands::search_notes,
            commands::list_dismissed,
            commands::undismiss,
            commands::sync_from_x,
            commands::x_folders,
            commands::x_status,
            commands::save_x_session,
            commands::clear_x_session,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
