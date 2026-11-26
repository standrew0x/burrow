//! Bounded, hidden, cookie-free metadata helper shared by online video providers.
use crate::error::{Error, Result};
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};
static BUNDLED_DIR: OnceLock<PathBuf> = OnceLock::new();
const MAX_JSON: u64 = 8 * 1024 * 1024;
const MAX_ERROR: u64 = 16 * 1024;
pub fn use_bundled_dir(dir: PathBuf) {
    let _ = BUNDLED_DIR.set(dir);
}
fn helper_path() -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    let bundled = BUNDLED_DIR.get().map(|dir| dir.join(name));
    if let Some(path) = bundled.filter(|path| path.is_file()) {
        return Ok(path);
    }
    // Dev builds deliberately do not run an arbitrary program from PATH.
    let dev = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/yt-dlp")
        .join(name);
    if dev.is_file() {
        return Ok(dev);
    }
    Err(Error::Link("Online video support is missing from this installation. Reinstall Burrow (developers: run scripts/fetch-yt-dlp.ps1).".into()))
}

pub fn json(page: &str, service: &str) -> Result<Value> {
    let mut command = Command::new(helper_path()?);
    command
        .args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-cache-dir",
            "--no-playlist",
            "--socket-timeout",
            "12",
            "--retries",
            "0",
            "--extractor-retries",
            "0",
            "--skip-download",
            "--dump-single-json",
            "--no-warnings",
            "--",
            page,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|_| {
        Error::Link(
            "Burrow could not start its online video helper. Try reinstalling Burrow.".into(),
        )
    })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    // Drain both pipes concurrently so a verbose failure cannot deadlock the
    // worker. Bound retained bytes but continue draining until the process ends.
    fn drain(mut reader: impl Read, cap: u64) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        reader.by_ref().take(cap + 1).read_to_end(&mut bytes)?;
        std::io::copy(&mut reader, &mut std::io::sink())?;
        Ok(bytes)
    }
    let output = std::thread::spawn(move || drain(stdout, MAX_JSON));
    let errors = std::thread::spawn(move || drain(stderr, MAX_ERROR));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() < Duration::from_secs(60) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(Error::Link(
                    if result.is_err() {
                        "The online video helper stopped unexpectedly. Try the link again."
                    } else {
                        "online video took too long to respond. Please try again."
                    }
                    .into(),
                ));
            }
        }
    };
    let bytes = output
        .join()
        .ok()
        .and_then(std::result::Result::ok)
        .unwrap_or_default();
    let stderr = errors
        .join()
        .ok()
        .and_then(std::result::Result::ok)
        .unwrap_or_default();
    if !status?.success() {
        return Err(extractor_error(service, &String::from_utf8_lossy(&stderr)));
    }
    if bytes.len() as u64 > MAX_JSON {
        return Err(Error::Link(
            "online video returned too much metadata for one video.".into(),
        ));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        Error::Link("online video returned unreadable video metadata. Please try again.".into())
    })
}

pub(crate) fn extractor_error(service: &str, message: &str) -> Error {
    let lower = message.to_lowercase();
    let explanation = if [
        "login",
        "log in",
        "private",
        "restricted",
        "unavailable",
        "not available",
    ]
    .iter()
    .any(|word| lower.contains(word))
    {
        "This video is private, unavailable, password protected, or requires a login. Burrow currently reads publicly accessible videos. Open its source to check access."
    } else if lower.contains("429") || lower.contains("rate") {
        "The source is limiting requests. Wait a little, then try adding the link again."
    } else {
        "The source could not provide this video. Check that it opens publicly and try again."
    };
    // Never surface helper stderr verbatim: it can contain signed URLs or
    // machine-specific configuration details.
    Error::Link(format!("{service}: {explanation}"))
}
