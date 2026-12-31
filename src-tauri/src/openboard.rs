//! Paired Openboard client. Adds references to its boards, and tells it where
//! this library is so its own window can browse it, read-only. Never reads
//! Openboard's owner key or database.
use crate::{
    error::{Error, Result},
    ingest::{self, AssetState},
    store::Library,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Connection {
    port: u16,
    token: String,
}
#[derive(Serialize, Deserialize, Debug)]
pub struct Board {
    pub id: String,
    pub title: String,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub connected: bool,
    /// Openboard answered, whether or not it accepted this connection.
    pub running: bool,
    /// A saved connection exists that Openboard has not revoked.
    pub paired: bool,
    pub port: u16,
    pub detail: String,
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SendReport {
    pub board_id: String,
    pub board_title: String,
    pub added: usize,
    pub duplicates: usize,
}

const PATH: &str = "openboard-connection.dpapi";

enum Failure {
    /// Nothing answered on the port, which normally means Openboard is closed.
    NoAnswer,
    Refused(u16),
    Other(&'static str),
}
impl Failure {
    fn message(&self, route: &str) -> &'static str {
        match self {
            Failure::NoAnswer => "Openboard did not respond. Open it and try again.",
            Failure::Other(message) => message,
            Failure::Refused(status) => match status {
                401 => "This connection has been revoked. Connect Burrow to Openboard again.",
                403 if route == "pair" => "The connection code is incorrect or expired. Generate a fresh code in Openboard.",
                404 => "Update Openboard to a version with Burrow support, or choose another board.",
                400 => "Openboard could not add these references. Check the board has room and the files are available.",
                409 => "A source file changed during transfer. Please try again.",
                503 => "Openboard can’t reach its library. Check that its drive is connected, then try again.",
                500..=599 if route != "send" => "Openboard is open but can’t use its library right now. Quit Openboard from its Settings, open it again, then try again.",
                _ => "Openboard could not complete the request. Try again.",
            },
        }
    }
}
fn error(message: &str) -> Error {
    Error::Media(message.into())
}
fn client(route: &str) -> std::result::Result<reqwest::blocking::Client, Failure> {
    // Only sending copies files, so nothing else has a reason to take long.
    let limit = if route == "send" { 180 } else { 15 };
    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(limit))
        .connect_timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| Failure::Other("Could not create the local Openboard connection."))
}
fn request<T: serde::de::DeserializeOwned>(
    port: u16,
    route: &str,
    token: Option<&str>,
    payload: serde_json::Value,
) -> Result<T> {
    call(port, route, token, payload).map_err(|failure| error(failure.message(route)))
}
fn call<T: serde::de::DeserializeOwned>(
    port: u16,
    route: &str,
    token: Option<&str>,
    payload: serde_json::Value,
) -> std::result::Result<T, Failure> {
    if port == 0 {
        return Err(Failure::Other("Enter a valid Openboard port."));
    }
    let mut req = client(route)?
        .post(format!(
            "http://127.0.0.1:{port}/integrations/burrow/v1/{route}"
        ))
        .header("X-Openboard-Client", "burrow")
        .json(&payload);
    if let Some(token) = token {
        req = req.header("X-Openboard-Capability", token);
    }
    let response = req.send().map_err(|_| Failure::NoAnswer)?;
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Other("Could not read Openboard's response."))?;
    if !status.is_success() {
        return Err(Failure::Refused(status.as_u16()));
    }
    if bytes.len() > 1024 * 1024 {
        return Err(Failure::Other("Openboard's response was too large."));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Failure::Other("Openboard returned an unreadable response."))
}

#[cfg(windows)]
fn crypt(bytes: &[u8], decrypt: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    if bytes.is_empty() || bytes.len() > 8192 {
        return Err(error("Invalid saved Openboard connection."));
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // DPAPI CurrentUser: the capability never appears in plaintext on disk.
    let success = unsafe {
        if decrypt {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if success == 0 {
        return Err(error(
            "Windows could not unlock the Openboard connection. Connect again.",
        ));
    }
    if output.cbData == 0 || output.pbData.is_null() {
        unsafe {
            LocalFree(output.pbData.cast());
        }
        return Err(error("Invalid saved Openboard connection."));
    }
    let data =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData.cast());
    }
    Ok(data)
}
#[cfg(not(windows))]
fn crypt(_bytes: &[u8], _decrypt: bool) -> Result<Vec<u8>> {
    Err(error(
        "The Openboard desktop connection currently requires Windows.",
    ))
}

fn load(root: &Path) -> Result<Option<Connection>> {
    let path = root.join(PATH);
    if !path.exists() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .map_err(|e| Error::io(&path, e))?
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::io(&path, e))?;
    let conn: Connection = serde_json::from_slice(&crypt(&bytes, true)?)
        .map_err(|_| error("Reconnect Openboard to replace the saved connection."))?;
    if conn.port == 0
        || conn.token.len() != 64
        || !conn.token.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(error("Invalid saved Openboard connection."));
    }
    Ok(Some(conn))
}
fn check(conn: &Connection) -> Status {
    let answer = call::<serde_json::Value>(
        conn.port,
        "status",
        Some(&conn.token),
        serde_json::json!({}),
    );
    let (running, paired, detail) = match &answer {
        Ok(_) => (true, true, "Connected to Openboard on this computer."),
        Err(Failure::NoAnswer) => (
            false,
            true,
            "Openboard isn’t open. Your connection is saved, so you won’t need a new code.",
        ),
        Err(failure) => (
            true,
            !matches!(failure, Failure::Refused(401)),
            failure.message("status"),
        ),
    };
    Status {
        connected: answer.is_ok(),
        running,
        paired,
        port: conn.port,
        detail: detail.into(),
    }
}
pub fn status(root: &Path) -> Result<Status> {
    Ok(match load(root)? {
        Some(conn) => check(&conn),
        None => Status {
            connected: false,
            running: false,
            paired: false,
            port: 47831,
            detail: "In Openboard, open Tools & settings, choose Connect Burrow, and generate a connection code.".into(),
        },
    })
}
/// Shortcuts made by Openboard's installer. They still work when it was
/// installed in a folder of the user's choosing.
fn shortcut() -> Option<PathBuf> {
    let start_menu = Path::new("Microsoft/Windows/Start Menu/Programs/Openboard.lnk");
    [
        dirs::data_dir().map(|folder| folder.join(start_menu)),
        // Where the installer puts it when set up for everyone on the computer.
        std::env::var_os("ProgramData").map(|folder| Path::new(&folder).join(start_menu)),
        dirs::desktop_dir().map(|folder| folder.join("Openboard.lnk")),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_file())
}
/// Opens Openboard if it is closed, then waits for it to answer.
pub fn start(root: &Path, open: impl FnOnce(&Path) -> bool) -> Result<Status> {
    let current = status(root)?;
    if current.running || !current.paired {
        return Ok(current);
    }
    if !shortcut().is_some_and(|path| open(&path)) {
        return Err(error(
            "Burrow couldn’t find Openboard. Open it yourself, then try again.",
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let current = status(root)?;
        if current.running {
            return Ok(current);
        }
        if Instant::now() >= deadline {
            return Err(error(
                "Openboard is taking a while to open. Try again once its window appears.",
            ));
        }
    }
}
pub fn pair(root: &Path, code: &str, port: u16) -> Result<Status> {
    let code = code.trim().to_ascii_lowercase();
    if code.len() != 24 || !code.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(error("Paste the connection code generated by Openboard."));
    }
    #[derive(Deserialize)]
    struct Pair {
        token: String,
    }
    let result: Pair = request(port, "pair", None, serde_json::json!({"code":code}))?;
    if result.token.len() != 64 || !result.token.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(error("Invalid Openboard pairing response."));
    }
    let conn = Connection {
        port,
        token: result.token,
    };
    let bytes = serde_json::to_vec(&conn).map_err(|_| error("Could not save the connection."))?;
    let encrypted = crypt(&bytes, false)?;
    let temp = root.join("openboard-connection.dpapi.new");
    std::fs::write(&temp, encrypted).map_err(|e| Error::io(&temp, e))?;
    std::fs::rename(&temp, root.join(PATH)).map_err(|e| Error::io(&temp, e))?;
    // An older Openboard can't browse Burrow; sending still works.
    let _ = announce(root, &conn);
    status(root)
}
/// Tells Openboard where this library is and how to open Burrow on a reference.
/// The existing pairing carries it, so no new code is needed.
fn announce(root: &Path, conn: &Connection) -> std::result::Result<(), Failure> {
    let program = std::env::current_exe().ok().filter(|path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("burrow.exe"))
    });
    call::<serde_json::Value>(
        conn.port,
        "library",
        Some(&conn.token),
        serde_json::json!({
            "root": root.to_string_lossy(),
            "identity": crate::show::identity(root),
            "exe": program.map(|path| path.to_string_lossy().into_owned()),
        }),
    )
    .map(|_| ())
}
/// Links the library for a pairing made before Openboard could browse it.
/// Openboard may be closed or older, so this keeps trying quietly.
pub fn keep_linked(root: PathBuf) {
    std::thread::spawn(move || {
        while let Ok(Some(conn)) = load(&root) {
            if matches!(announce(&root, &conn), Ok(()) | Err(Failure::Refused(401))) {
                return;
            }
            std::thread::sleep(Duration::from_secs(20));
        }
    });
}
pub fn boards(root: &Path) -> Result<Vec<Board>> {
    let conn = load(root)?.ok_or_else(|| error("Connect to Openboard first."))?;
    request(
        conn.port,
        "boards",
        Some(&conn.token),
        serde_json::json!({}),
    )
}
pub fn disconnect(root: &Path) -> Result<()> {
    if let Some(conn) = load(root)? {
        let _: serde_json::Value = request(
            conn.port,
            "disconnect",
            Some(&conn.token),
            serde_json::json!({}),
        )?;
        let path = root.join(PATH);
        std::fs::remove_file(&path).map_err(|e| Error::io(&path, e))?;
    }
    Ok(())
}
pub fn send(root: &Path, asset_ids: Vec<i64>, board_id: &str, copy: bool) -> Result<SendReport> {
    if asset_ids.is_empty() || asset_ids.len() > 100 {
        return Err(error("Select between 1 and 100 references to send."));
    }
    let conn = load(root)?.ok_or_else(|| error("Connect to Openboard first."))?;
    let library = Library::open(root)?;
    let db = crate::db::open(&library.db_path())?;
    let identity = crate::show::identity(root);
    let mut items = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for id in asset_ids {
        if !seen.insert(id) {
            continue;
        }
        let asset = ingest::asset_by_id(&library, &db, id)?
            .ok_or_else(|| error("One reference is no longer in Burrow."))?;
        let mut item = serde_json::json!({"key":format!("{identity}-{id}"),"title":asset.original_name,"note":asset.note});
        if asset.state == AssetState::Local {
            let path = asset.local_path.unwrap_or(asset.blob_path);
            if !Path::new(&path).is_file() {
                return Err(error(
                    "A source file is unavailable. Connect its drive or locate it before sending.",
                ));
            }
            item["path"] = path.into();
        } else {
            let url = asset
                .source_url
                .or(asset.remote_url)
                .ok_or_else(|| error("This linked reference has no source URL."))?;
            item["url"] = url.into();
            if let (Some(start), Some(end)) = (asset.clip_start_ms, asset.clip_end_ms) {
                item["range"] = serde_json::json!({"start":start,"end":end});
            }
        }
        items.push(item);
    }
    request(
        conn.port,
        "send",
        Some(&conn.token),
        serde_json::json!({"boardId":board_id,"mode":if copy {"copy"} else {"reference"},"items":items}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(windows)]
    fn connection_is_windows_encrypted_and_round_trips() {
        let secret = b"synthetic_capability_for_test_only";
        let data = crypt(secret, false).unwrap();
        assert!(!data.windows(secret.len()).any(|w| w == secret));
        assert_eq!(crypt(&data, true).unwrap(), secret);
    }
    /// Answers one request with the given status line and body.
    fn answer_once(reply: &'static str) -> u16 {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"}") {
                let mut buffer = [0; 1024];
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            write!(
                stream,
                "HTTP/1.1 {reply}\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}"
            )
            .unwrap();
        });
        port
    }
    fn checked(port: u16) -> (bool, bool, bool) {
        let status = check(&Connection {
            port,
            token: "a".repeat(64),
        });
        (status.connected, status.running, status.paired)
    }
    #[test]
    fn a_closed_openboard_keeps_the_saved_connection() {
        let free = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(checked(free), (false, false, true));
    }
    #[test]
    fn only_a_revoked_connection_needs_a_new_code() {
        assert_eq!(checked(answer_once("200 OK")), (true, true, true));
        assert_eq!(
            checked(answer_once("401 Unauthorized")),
            (false, true, false)
        );
        assert_eq!(
            checked(answer_once("500 Internal Server Error")),
            (false, true, true)
        );
    }
    #[test]
    fn an_older_openboard_without_library_browsing_is_not_an_error_to_act_on() {
        let conn = |port| Connection {
            port,
            token: "a".repeat(64),
        };
        let root = Path::new("C:\\library");
        assert!(announce(root, &conn(answer_once("200 OK"))).is_ok());
        assert!(matches!(
            announce(root, &conn(answer_once("404 Not Found"))),
            Err(Failure::Refused(404))
        ));
    }
    #[test]
    fn malformed_pairing_is_rejected_before_contacting_any_server() {
        assert!(pair(Path::new("."), "bad", 0).is_err());
    }

    #[test]
    #[ignore = "requires isolated OPENBOARD_TEST_ROOT, OPENBOARD_TEST_CODE and OPENBOARD_TEST_PORT"]
    fn native_client_pairs_sends_and_revokes() {
        let root = std::path::PathBuf::from(std::env::var_os("OPENBOARD_TEST_ROOT").unwrap());
        let code = std::env::var("OPENBOARD_TEST_CODE").unwrap();
        let port: u16 = std::env::var("OPENBOARD_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        let library = Library::open(&root).unwrap();
        assert!(pair(&root, &code, port).unwrap().connected);
        let target = boards(&root)
            .unwrap()
            .into_iter()
            .find(|board| board.title == "Native Burrow handoff")
            .unwrap();
        let source = root.join("Native client test.png");
        image::RgbaImage::new(8, 8).save(&source).unwrap();
        let db = crate::db::open(&library.db_path()).unwrap();
        db.execute("INSERT INTO assets(hash,kind,ext,mime,width,height,bytes,original_name,imported_at,state,local_path)
            VALUES(?1,'image','png','image/png',8,8,100,'Native client test',1,'local',?2)",
            rusqlite::params!["a".repeat(64),source.to_string_lossy()]).unwrap();
        let id = db.last_insert_rowid();
        let report = send(&root, vec![id], &target.id, true).unwrap();
        assert_eq!(report.added, 1);
        let repeated = send(&root, vec![id], &target.id, true).unwrap();
        assert_eq!((repeated.added, repeated.duplicates), (0, 1));
        assert!(source.is_file());
        disconnect(&root).unwrap();
        assert!(!root.join(PATH).exists());
        assert!(!status(&root).unwrap().connected);
        println!(
            "Native client pairing, encrypted storage, media handoff, retry and revocation passed"
        );
    }
}
