//! Paired, append-only Openboard client. Never reads its owner key or database.
use crate::{
    error::{Error, Result},
    ingest::{self, AssetState},
    store::Library,
};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, time::Duration};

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
    pub running: bool,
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
fn error(message: &str) -> Error {
    Error::Media(message.into())
}
fn client() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| error("Could not create the local Openboard connection."))
}
fn request<T: serde::de::DeserializeOwned>(
    port: u16,
    route: &str,
    token: Option<&str>,
    payload: serde_json::Value,
) -> Result<T> {
    if port == 0 {
        return Err(error("Enter a valid Openboard port."));
    }
    let mut req = client()?
        .post(format!(
            "http://127.0.0.1:{port}/integrations/burrow/v1/{route}"
        ))
        .header("X-Openboard-Client", "burrow")
        .json(&payload);
    if let Some(token) = token {
        req = req.header("X-Openboard-Capability", token);
    }
    let response = req
        .send()
        .map_err(|_| error("Openboard did not respond. Open it and try again."))?;
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| error("Could not read Openboard's response."))?;
    if !status.is_success() {
        return Err(error(match status.as_u16() {
            401 => "This connection has been revoked. Connect Burrow to Openboard again.",
            403 if route == "pair" => "The connection code is incorrect or expired. Generate a fresh code in Openboard.",
            404 => "Update Openboard to a version with Burrow support, or choose another board.",
            400 => "Openboard could not add these references. Check the board has room and the files are available.",
            409 => "A source file changed during transfer. Please try again.",
            _ => "Openboard could not complete the request. Try again.",
        }));
    }
    if bytes.len() > 1024 * 1024 {
        return Err(error("Openboard's response was too large."));
    }
    serde_json::from_slice(&bytes).map_err(|_| error("Openboard returned an unreadable response."))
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
pub fn status(root: &Path) -> Result<Status> {
    let conn = load(root)?;
    let port = conn.as_ref().map(|c| c.port).unwrap_or(47831);
    if let Some(conn) = conn {
        return match request::<serde_json::Value>(
            port,
            "status",
            Some(&conn.token),
            serde_json::json!({}),
        ) {
            Ok(_) => Ok(Status {
                connected: true,
                running: true,
                port,
                detail: "Connected to Openboard on this computer.".into(),
            }),
            Err(e) => Ok(Status {
                connected: false,
                running: false,
                port,
                detail: e.to_string(),
            }),
        };
    }
    Ok(Status {
        connected: false,
        running: false,
        port,
        detail: "In Openboard, choose Connect Burrow and generate a connection code.".into(),
    })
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
    status(root)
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
    let identity = blake3::hash(root.to_string_lossy().as_bytes())
        .to_hex()
        .to_string();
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
