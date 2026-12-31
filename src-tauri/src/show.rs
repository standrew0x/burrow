//! One Burrow window per library, and Openboard's "Show in Burrow" requests.
//!
//! Openboard starts `burrow.exe --show-reference=<key>`. If Burrow is already
//! open on this library, the new process passes the request to it and exits.
//! Nothing listens on the network, and the argument can only name a reference
//! to look at: it is checked here and never treated as a path or a command.

use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;
use serde::Serialize;

use crate::error::Result;
use crate::ingest::{self, AssetRow};
use crate::store::Library;

const FLAG: &str = "--show-reference=";
/// Told to the window when a request is waiting.
pub const EVENT: &str = "show-reference";

/// Identifies a library in the keys of cards sent to Openboard.
pub fn identity(root: &Path) -> String {
    blake3::hash(root.to_string_lossy().as_bytes())
        .to_hex()
        .to_string()
}

/// Splits `<library identity>-<reference id>`. Anything else is refused.
fn parse(key: &str) -> Option<(&str, i64)> {
    let (library, id) = key.split_once('-')?;
    let hex = |c: u8| c.is_ascii_digit() || (b'a'..=b'f').contains(&c);
    if library.len() != 64
        || !library.bytes().all(hex)
        || id.is_empty()
        || id.len() > 16
        || id.starts_with('0')
        || !id.bytes().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((library, id.parse().ok()?))
}

/// The first well-formed request on a command line.
pub fn requested(args: impl IntoIterator<Item = String>) -> Option<String> {
    args.into_iter()
        .filter_map(|arg| arg.strip_prefix(FLAG).map(str::to_owned))
        .find(|key| parse(key).is_some())
}

/// The request waiting for the window to pick it up.
#[derive(Default)]
pub struct Pending(pub Mutex<Option<String>>);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    pub asset: Option<AssetRow>,
    pub problem: Option<&'static str>,
}

/// Finds the requested reference, or says in plain words why it can't be shown.
pub fn find(library: &Library, conn: &Connection, key: &str) -> Result<Shown> {
    let problem = |text| {
        Ok(Shown {
            asset: None,
            problem: Some(text),
        })
    };
    let Some((owner, id)) = parse(key) else {
        return problem("Openboard asked for a reference Burrow doesn’t recognise.");
    };
    if owner != identity(library.root()) {
        return problem(
            "That card came from a different Burrow library, so it can’t be shown in this one.",
        );
    }
    match ingest::asset_by_id(library, conn, id)? {
        Some(asset) => Ok(Shown {
            asset: Some(asset),
            problem: None,
        }),
        None => problem("That reference was deleted from Burrow. The card in Openboard is kept."),
    }
}

#[cfg(windows)]
mod instance {
    use super::{identity, parse};
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE},
        UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY},
    };

    /// Held by the first Burrow on a library for as long as it runs. Windows
    /// removes the event when the process ends, so a crash leaves nothing behind.
    pub struct First {
        event: HANDLE,
        request: PathBuf,
    }
    // The handle is only ever waited on, from the one thread that owns it.
    unsafe impl Send for First {}

    /// `None` means Burrow is already open on this library and has been told.
    pub fn claim(root: &Path, key: Option<&str>) -> Option<First> {
        let request = root.join("show-request");
        let name: Vec<u16> = format!("Local\\co.burrow.app.{}\0", &identity(root)[..32])
            .encode_utf16()
            .collect();
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if !event.is_null() && exists {
            if let Some(key) = key {
                let temp = root.join(format!("show-request.{}", std::process::id()));
                let saved =
                    std::fs::write(&temp, key).and_then(|()| std::fs::rename(&temp, &request));
                if saved.is_err() {
                    let _ = std::fs::remove_file(&temp);
                }
            }
            unsafe {
                // Windows only lets a window come forward if the program in
                // front allows it, and that permission reached this process.
                AllowSetForegroundWindow(ASFW_ANY);
                SetEvent(event);
                CloseHandle(event);
            }
            return None;
        }
        // Left by a request that nobody was open to receive.
        let _ = std::fs::remove_file(&request);
        Some(First { event, request })
    }

    impl First {
        /// Calls back each time Burrow is started again, with its request.
        pub fn listen(self, mut again: impl FnMut(Option<String>) + Send + 'static) {
            std::thread::spawn(move || {
                let first = self;
                while !first.event.is_null()
                    && unsafe { WaitForSingleObject(first.event, INFINITE) } == WAIT_OBJECT_0
                {
                    again(first.take());
                }
            });
        }

        pub(super) fn take(&self) -> Option<String> {
            let mut key = String::new();
            let read = std::fs::File::open(&self.request)
                .and_then(|file| file.take(100).read_to_string(&mut key));
            let _ = std::fs::remove_file(&self.request);
            read.ok()?;
            parse(&key)?;
            Some(key)
        }
    }
    impl Drop for First {
        fn drop(&mut self) {
            if !self.event.is_null() {
                unsafe { CloseHandle(self.event) };
            }
        }
    }
}
#[cfg(windows)]
pub use instance::{claim, First};

#[cfg(test)]
mod tests {
    use super::*;

    fn library(name: &str) -> (Library, Connection, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("burrow-show-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let library = Library::open(&root).unwrap();
        let conn = crate::db::open(&library.db_path()).unwrap();
        (library, conn, root)
    }

    #[test]
    fn only_a_library_and_reference_number_is_accepted() {
        let library = "a1".repeat(32);
        assert_eq!(parse(&format!("{library}-42")), Some((&library[..], 42)));
        for key in [
            "",
            "42",
            &library,
            &format!("{library}-"),
            &format!("{library}-0"),
            &format!("{library}-042"),
            &format!("{library}--4"),
            &format!("{library}-4 --x"),
            &format!("{library}-4\n"),
            &format!("{library}-99999999999999999"),
            &format!("{}-4", library.to_uppercase()),
            &format!("{}-4", "g1".repeat(32)),
            &format!("..\\{library}-4"),
        ] {
            assert_eq!(parse(key), None, "{key:?}");
        }
    }

    #[test]
    fn other_arguments_are_ignored() {
        let key = format!("{}-7", "0".repeat(64));
        let args = |list: &[&str]| requested(list.iter().map(|arg| arg.to_string()));
        assert_eq!(args(&["burrow.exe"]), None);
        assert_eq!(args(&["burrow.exe", "C:\\video.mp4", &key]), None);
        assert_eq!(args(&["burrow.exe", "--show-reference=../x"]), None);
        assert_eq!(
            args(&["burrow.exe", &format!("--show-reference={key}")]),
            Some(key)
        );
    }

    #[test]
    fn deleted_and_foreign_references_are_explained() {
        let (library, conn, root) = library("find");
        conn.execute(
            "INSERT INTO assets (hash, kind, ext, mime, width, height, bytes, imported_at)
             VALUES ('ab', 'image', 'png', 'image/png', 4, 4, 16, 0)",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        let own = identity(&root);
        let shown = find(&library, &conn, &format!("{own}-{id}")).unwrap();
        assert_eq!(shown.asset.unwrap().id, id);
        let gone = find(&library, &conn, &format!("{own}-{}", id + 1)).unwrap();
        assert!(gone.asset.is_none() && gone.problem.unwrap().contains("deleted"));
        let foreign = find(&library, &conn, &format!("{}-{id}", "0".repeat(64))).unwrap();
        assert!(foreign.asset.is_none() && foreign.problem.unwrap().contains("different"));
        assert!(find(&library, &conn, "junk").unwrap().asset.is_none());
        drop(conn);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(windows)]
    fn a_second_start_hands_its_request_to_the_first() {
        let (_, conn, root) = library("again");
        let key = format!("{}-7", identity(&root));
        std::fs::write(root.join("show-request"), "stale").unwrap();
        let first = claim(&root, None).expect("nothing else is open");
        assert!(!root.join("show-request").exists());

        let (send, receive) = std::sync::mpsc::channel();
        first.listen(move |request| send.send(request).unwrap());
        let wait = || receive.recv_timeout(std::time::Duration::from_secs(5));
        assert!(claim(&root, Some(&key)).is_none());
        assert_eq!(wait().unwrap(), Some(key));
        assert!(!root.join("show-request").exists());
        // Started again without a request, or with a file someone tampered with.
        assert!(claim(&root, None).is_none());
        assert_eq!(wait().unwrap(), None);
        std::fs::write(root.join("show-request"), "..\\elsewhere").unwrap();
        assert!(claim(&root, None).is_none());
        assert_eq!(wait().unwrap(), None);

        // A different library gets its own window.
        let (_, other_conn, other) = library("other");
        assert!(claim(&other, None).is_some());
        drop((conn, other_conn));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(other);
    }
}
