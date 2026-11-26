//! Video probing and frame extraction, via ffmpeg/ffprobe as child processes.
//!
//! Shelling out rather than linking `ffmpeg-next`: the C bindings are a
//! miserable build on Windows/MSVC, and a process boundary keeps ffmpeg's
//! licence from reaching into this binary. That separation is what makes it
//! legitimate to ship an LGPL ffmpeg alongside the app.
//!
//! The shipped build lives in the bundle's resources and is preferred; a copy
//! on PATH is the fallback, which is what the CLI examples and `tauri dev` use.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::error::{Error, Result};

/// Container extensions offered to the directory walker and drag-drop.
/// Actual format is confirmed by ffprobe, not by this list.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "mpg", "mpeg", "m2ts", "ts",
];

/// Where to grab the poster frame, as a fraction of duration.
///
/// Not frame 0: videos routinely open on black, a fade-in, or a slate, and a
/// black thumbnail is both useless in the grid and poisons the OkLab palette
/// with a colour the video does not actually contain.
const POSTER_FRACTION: f64 = 0.10;
const POSTER_MIN_SECONDS: f64 = 0.5;
const POSTER_MAX_SECONDS: f64 = 10.0;

#[derive(Debug, Clone, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub duration_ms: i64,
    pub codec: String,
    pub has_audio: bool,
}

// --- ffprobe JSON shape (only the fields we consume) ---

#[derive(Deserialize)]
struct ProbeOutput {
    #[serde(default)]
    streams: Vec<ProbeStream>,
    #[serde(default)]
    format: Option<ProbeFormat>,
}

#[derive(Deserialize)]
struct ProbeStream {
    #[serde(default)]
    codec_type: String,
    #[serde(default)]
    codec_name: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    duration: Option<String>,
}

#[derive(Deserialize)]
struct ProbeFormat {
    #[serde(default)]
    duration: Option<String>,
}

/// Directory holding the bundled ffmpeg, set once at startup.
static BUNDLED_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Points the module at the bundled ffmpeg. Called once from `run()` with the
/// resolved resource directory; later calls are ignored.
pub fn use_bundled_dir(dir: PathBuf) {
    let _ = BUNDLED_DIR.set(dir);
}

/// Absolute path to the bundled tool, or the bare name so the OS searches PATH.
///
/// Existence is checked rather than assumed: a dev build has no resource
/// directory, and handing back a path that is not there would turn a perfectly
/// good PATH install into a confusing "not found".
fn tool(name: &str) -> PathBuf {
    if let Some(dir) = BUNDLED_DIR.get() {
        let exe = dir.join(format!("{name}.exe"));
        if exe.is_file() {
            return exe;
        }
    }
    PathBuf::from(name)
}

/// Creates a media-tool process without flashing a console window on Windows.
/// Burrow is a GUI app; the subprocess is an implementation detail and should
/// never steal focus while somebody is browsing the library.
fn media_command(name: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new(tool(name));
        // CREATE_NO_WINDOW from WinBase.h. Keeping the value local avoids
        // adding a Windows bindings crate for one stable process flag.
        command.creation_flags(0x0800_0000);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(tool(name))
    }
}

/// Remux Vimeo's adaptive video and audio; runs only after Download is chosen.
/// Stream-copying avoids encoding work while the rest of the app stays usable.
pub fn save_hls(url: &str, dest: &Path, duration_seconds: Option<u32>) -> Result<u64> {
    if !crate::vimeo::is_media_url(url) {
        return Err(Error::Media("Untrusted Vimeo stream.".into()));
    }
    crate::link::check_fetchable(url)?;
    let mut command = media_command("ffmpeg");
    command.args([
        "-v",
        "error",
        "-nostdin",
        "-n",
        "-rw_timeout",
        "15000000",
        "-protocol_whitelist",
        "http,https,tcp,tls,crypto",
        "-headers",
        "Referer: https://player.vimeo.com/\r\n",
        "-i",
        url,
    ]);
    if let Some(seconds) = duration_seconds {
        command.args(["-t", &seconds.to_string()]);
    }
    let result = command
        .args([
            "-sn",
            "-dn",
            "-c",
            "copy",
            "-threads",
            "1",
            "-fs",
            "4294967296",
            "-map_metadata",
            "-1",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(dest)
        .output()
        .map_err(|e| tool_missing("ffmpeg", &e))?;
    let bytes = dest.metadata().map(|m| m.len()).unwrap_or(0);
    if !result.status.success() || bytes == 0 || bytes >= 4 * 1024 * 1024 * 1024 {
        let _ = std::fs::remove_file(dest);
        return Err(Error::Media(
            "Vimeo's video could not be saved. Check the source and try again.".into(),
        ));
    }
    Ok(bytes)
}

fn tool_missing(name: &str, e: &std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        Error::Ffmpeg(format!(
            "{name} could not be found. It ships with Burrow, so this usually means \
             the install is incomplete -- reinstall, or put {name} on PATH."
        ))
    } else {
        Error::Ffmpeg(format!("could not run {name}: {e}"))
    }
}

/// True when both tools can be executed. Used to give one clear message up
/// front instead of one failure per dropped file.
pub fn tooling_available() -> bool {
    ["ffprobe", "ffmpeg"].iter().all(|name| {
        media_command(name)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    })
}

/// Protocols ffmpeg may use when the input is a URL.
///
/// ffmpeg speaks far more than HTTP -- `file`, `concat`, `subfile` and friends
/// are all enabled by default, and a URL that redirects into one of those turns
/// a thumbnail request into a local file read. The input is remote-controlled,
/// so the protocol set has to be stated rather than defaulted.
const REMOTE_PROTOCOLS: &str = "http,https,tcp,tls,crypto";

/// Where ffmpeg should read from.
#[derive(Debug, Clone, Copy)]
pub enum Source<'a> {
    File(&'a Path),
    /// An `https://` URL, read over the network by ffmpeg itself. Only a few
    /// seconds around the seek point get transferred, not the whole file.
    Url(&'a str),
}

impl Source<'_> {
    fn describe(&self) -> String {
        match self {
            Source::File(p) => p.display().to_string(),
            Source::Url(u) => (*u).to_string(),
        }
    }

    /// Arguments that must precede `-i`.
    fn guard_args(&self) -> Vec<&'static str> {
        match self {
            Source::File(_) => Vec::new(),
            Source::Url(_) => vec!["-protocol_whitelist", REMOTE_PROTOCOLS],
        }
    }

    fn input(&self) -> &std::ffi::OsStr {
        match self {
            Source::File(p) => p.as_os_str(),
            Source::Url(u) => std::ffi::OsStr::new(*u),
        }
    }
}

/// Reads stream metadata. `Ok(None)` means the file has no video stream --
/// an audio file, or something ffprobe understands but we do not want.
pub fn probe(path: &Path) -> Result<Option<VideoInfo>> {
    probe_source(Source::File(path))
}

/// Reads stream metadata from a file or a remote URL.
pub fn probe_source(source: Source<'_>) -> Result<Option<VideoInfo>> {
    let output = media_command("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,codec_name,width,height,duration",
            "-show_entries",
            "format=duration",
            "-print_format",
            "json",
        ])
        .args(source.guard_args())
        .arg(source.input())
        .output()
        .map_err(|e| tool_missing("ffprobe", &e))?;

    if !output.status.success() {
        // Not an error: ffprobe rejects non-media files, which is how a .txt
        // gets classified rather than crashing the import.
        return Ok(None);
    }

    let parsed: ProbeOutput = serde_json::from_slice(&output.stdout)
        .map_err(|e| Error::Ffmpeg(format!("could not parse ffprobe output: {e}")))?;

    let has_audio = parsed.streams.iter().any(|s| s.codec_type == "audio");

    let Some(video) = parsed.streams.iter().find(|s| s.codec_type == "video") else {
        return Ok(None);
    };

    // Some containers (notably MKV) omit per-stream duration and only carry it
    // at format level, so fall back rather than reporting a 0-length video.
    let seconds = video
        .duration
        .as_deref()
        .and_then(|d| d.parse::<f64>().ok())
        .or_else(|| {
            parsed
                .format
                .as_ref()
                .and_then(|f| f.duration.as_deref())
                .and_then(|d| d.parse::<f64>().ok())
        })
        .unwrap_or(0.0);

    Ok(Some(VideoInfo {
        width: video.width.unwrap_or(0),
        height: video.height.unwrap_or(0),
        duration_ms: (seconds * 1000.0).round().max(0.0) as i64,
        codec: video.codec_name.clone(),
        has_audio,
    }))
}

/// Seek offset for the poster frame, in seconds.
pub fn poster_offset_seconds(duration_ms: i64) -> f64 {
    if duration_ms <= 0 {
        return 0.0;
    }
    let seconds = duration_ms as f64 / 1000.0;
    (seconds * POSTER_FRACTION)
        .clamp(POSTER_MIN_SECONDS, POSTER_MAX_SECONDS)
        // Never seek past the end -- a 1s clip would otherwise seek to 0.5s of
        // a 0.5s remainder and decode nothing.
        .min(seconds * 0.9)
}

/// Decodes one frame and returns it as PNG bytes.
///
/// Piped through stdout rather than a temp file: no cleanup, no collisions
/// between parallel imports, and the frame is small enough to hold in memory.
pub fn extract_poster_frame(path: &Path, duration_ms: i64) -> Result<Vec<u8>> {
    extract_poster_frame_from(Source::File(path), duration_ms)
}

/// Decodes the frame nearest a requested playback position as a full-resolution
/// PNG. This is the video equivalent of VLC's snapshot command: no window,
/// controls, cursor, or other screen content can enter the result because the
/// pixels come directly from the media stream.
pub fn extract_frame_at(path: &Path, position_ms: i64) -> Result<Vec<u8>> {
    let offset = position_ms.max(0) as f64 / 1000.0;
    let output = media_command("ffmpeg")
        .args(["-v", "error"])
        // Input seeking is fast enough for long reference clips and decoding
        // one frame after the nearest keyframe keeps the UI wait short.
        .args(["-ss", &format!("{offset:.3}")])
        .arg("-i")
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-an",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .output()
        .map_err(|e| tool_missing("ffmpeg", &e))?;

    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().last().unwrap_or("no output").trim();
        return Err(Error::Ffmpeg(format!(
            "could not capture the video frame at {offset:.3}s from {}: {detail}",
            path.display()
        )));
    }

    Ok(output.stdout)
}

/// Writes one non-destructive in/out selection to a standalone MP4.
///
/// Fast mode copies the existing streams and therefore starts on the nearest
/// usable keyframe. Precise mode decodes and re-encodes the selected range so
/// its first and last frames follow the requested playhead positions.
pub fn render_clip(
    input: &Path,
    output: &Path,
    start_ms: i64,
    end_ms: i64,
    precise: bool,
) -> Result<()> {
    if start_ms < 0 || end_ms <= start_ms {
        return Err(Error::Ffmpeg(
            "clip end must be after clip start".to_string(),
        ));
    }
    let start = start_ms as f64 / 1_000.0;
    let duration = (end_ms - start_ms) as f64 / 1_000.0;
    // The LGPL bundle includes OpenH264, not GPL-only libx264. Inspect the
    // actual executable rather than assuming the development PATH build.
    let encoder = if precise {
        let encoders = media_command("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .map_err(|error| tool_missing("ffmpeg", &error))?;
        let listing = String::from_utf8_lossy(&encoders.stdout);
        Some(
            if listing.split_whitespace().any(|word| word == "libx264") {
                "libx264"
            } else if listing.split_whitespace().any(|word| word == "libopenh264") {
                "libopenh264"
            } else {
                return Err(Error::Ffmpeg(
                "Precise clipping needs an H.264 encoder. Reinstall Burrow's bundled media tools, or use Fast mode.".to_string(),
            ));
            },
        )
    } else {
        None
    };
    let mut command = media_command("ffmpeg");
    command
        .args(["-v", "error", "-y", "-ss", &format!("{start:.3}")])
        .arg("-i")
        .arg(input)
        .args([
            "-t",
            &format!("{duration:.3}"),
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-map_metadata",
            "-1",
        ]);
    if let Some(encoder) = encoder {
        command.args(["-c:v", encoder]);
        if encoder == "libx264" {
            command.args(["-preset", "medium", "-crf", "18"]);
        } else {
            // OpenH264 uses bitrate-based quality, and supports even-sized
            // YUV420 frames. Padding preserves odd-dimension source pixels.
            let info =
                probe(input)?.ok_or_else(|| Error::Ffmpeg("No video stream found".to_string()))?;
            let bitrate = (u64::from(info.width) * u64::from(info.height) * 6).max(2_000_000);
            command.args(["-b:v", &bitrate.to_string()]);
        }
        command.args([
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
        ]);
    } else {
        command.args(["-c", "copy", "-avoid_negative_ts", "make_zero"]);
    }
    let output_result = command
        .args(["-movflags", "+faststart"])
        .arg(output)
        .output()
        .map_err(|error| tool_missing("ffmpeg", &error))?;
    if !output_result.status.success() || !output.is_file() {
        let stderr = String::from_utf8_lossy(&output_result.stderr);
        let detail = stderr.trim();
        return Err(Error::Ffmpeg(format!(
            "could not create clip from {}: {detail}",
            input.display()
        )));
    }
    Ok(())
}

/// Decodes one frame from a file or a remote URL.
///
/// Against a URL this is a range request around the seek point rather than a
/// full download, which is what makes it affordable to thumbnail a video that
/// is only ever going to be linked.
pub fn extract_poster_frame_from(source: Source<'_>, duration_ms: i64) -> Result<Vec<u8>> {
    let offset = poster_offset_seconds(duration_ms);

    let output = media_command("ffmpeg")
        .args(["-v", "error"])
        .args(source.guard_args())
        // -ss BEFORE -i is the fast path: ffmpeg seeks the container instead of
        // decoding every frame up to the offset. On a long video that is the
        // difference between milliseconds and tens of seconds.
        .args(["-ss", &format!("{offset:.3}")])
        .arg("-i")
        .arg(source.input())
        .args([
            "-frames:v",
            "1",
            "-an",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "-",
        ])
        .output()
        .map_err(|e| tool_missing("ffmpeg", &e))?;

    if !output.status.success() || output.stdout.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().last().unwrap_or("no output").trim();
        return Err(Error::Ffmpeg(format!(
            "could not extract a frame from {}: {detail}",
            source.describe()
        )));
    }

    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders a few seconds of colour bars so the tests exercise real ffmpeg
    /// rather than mocking it. Returns None when ffmpeg is unavailable.
    fn synth_video(name: &str, seconds: u32) -> Option<std::path::PathBuf> {
        if !tooling_available() {
            return None;
        }
        let path =
            std::env::temp_dir().join(format!("burrow-vid-{}-{name}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let status = media_command("ffmpeg")
            .args(["-v", "error", "-y"])
            .args([
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc=size=320x240:rate=10:duration={seconds}"),
            ])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&path)
            .status()
            .ok()?;
        status.success().then_some(path)
    }

    #[test]
    fn poster_offset_is_clamped_and_never_past_the_end() {
        // 10% of a 100s video, within bounds.
        assert!((poster_offset_seconds(100_000) - 10.0).abs() < 1e-6);
        // Long video: capped rather than seeking minutes in.
        assert!((poster_offset_seconds(3_600_000) - POSTER_MAX_SECONDS).abs() < 1e-6);
        // Very short clip: must stay inside the clip.
        let short = poster_offset_seconds(1_000);
        assert!(short < 1.0, "offset {short} would seek past a 1s clip");
        // Degenerate input must not panic or go negative.
        assert_eq!(poster_offset_seconds(0), 0.0);
        assert_eq!(poster_offset_seconds(-5), 0.0);
    }

    #[test]
    fn probe_reads_dimensions_and_duration() {
        let Some(path) = synth_video("probe", 3) else {
            eprintln!("ffmpeg unavailable, skipping");
            return;
        };
        let info = probe(&path)
            .expect("probe")
            .expect("should have a video stream");

        assert_eq!((info.width, info.height), (320, 240));
        assert!(
            (info.duration_ms - 3000).abs() < 400,
            "expected ~3000ms, got {}",
            info.duration_ms
        );
        assert!(!info.codec.is_empty());
        assert!(!info.has_audio, "testsrc has no audio track");

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn probe_returns_none_for_a_non_video() {
        if !tooling_available() {
            return;
        }
        let path = std::env::temp_dir().join(format!("burrow-notvid-{}.txt", std::process::id()));
        std::fs::write(&path, b"definitely not a video").unwrap();

        assert_eq!(probe(&path).expect("probe should not error"), None);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn extracted_frame_is_a_decodable_png() {
        let Some(path) = synth_video("frame", 3) else {
            eprintln!("ffmpeg unavailable, skipping");
            return;
        };
        let info = probe(&path).unwrap().unwrap();
        let png = extract_poster_frame(&path, info.duration_ms).expect("extract");

        assert_eq!(&png[1..4], b"PNG");
        let decoded = image::load_from_memory(&png).expect("frame should decode");
        assert_eq!(
            (decoded.width(), decoded.height()),
            (320, 240),
            "frame should match the source dimensions"
        );

        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn explicit_snapshot_is_a_full_size_png() {
        let Some(path) = synth_video("snapshot", 3) else {
            eprintln!("ffmpeg unavailable, skipping");
            return;
        };
        let png = extract_frame_at(&path, 1_250).expect("capture");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let decoded = image::load_from_memory(&png).expect("snapshot should decode");
        assert_eq!((decoded.width(), decoded.height()), (320, 240));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn precise_clip_renders_only_the_selected_range() {
        let Some(path) = synth_video("clip-source", 4) else {
            eprintln!("ffmpeg unavailable, skipping");
            return;
        };
        let output =
            std::env::temp_dir().join(format!("burrow-vid-{}-clip-output.mp4", std::process::id()));
        let _ = std::fs::remove_file(&output);
        render_clip(&path, &output, 1_000, 2_500, true).expect("render clip");
        let info = probe(&output).unwrap().unwrap();
        assert!(
            (info.duration_ms - 1_500).abs() < 250,
            "expected a 1.5s clip, got {}ms",
            info.duration_ms
        );
        std::fs::remove_file(path).ok();
        std::fs::remove_file(output).ok();
    }

    #[test]
    fn bundled_encoder_renders_clips_at_both_source_boundaries() {
        let bundled = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../vendor/ffmpeg");
        if !bundled.join("ffmpeg.exe").is_file() {
            return;
        }
        use_bundled_dir(bundled);
        let path = synth_video("clip-boundary-source", 4).expect("synthetic source");
        let duration = probe(&path).unwrap().unwrap().duration_ms;
        for (index, (start, end)) in [(0, 1_500), (2_000, duration), (0, duration)]
            .into_iter()
            .enumerate()
        {
            let output = std::env::temp_dir().join(format!(
                "burrow-boundary-{}-{index}.mp4",
                std::process::id()
            ));
            render_clip(&path, &output, start, end, true).expect("bundled boundary export");
            let info = probe(&output).unwrap().unwrap();
            assert_eq!(info.codec, "h264");
            assert!((info.duration_ms - (end - start)).abs() < 250);
            std::fs::remove_file(output).ok();
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn extract_reports_a_useful_error_for_a_broken_file() {
        if !tooling_available() {
            return;
        }
        let path = std::env::temp_dir().join(format!("burrow-broken-{}.mp4", std::process::id()));
        std::fs::write(&path, b"not actually an mp4").unwrap();

        let err = extract_poster_frame(&path, 1000).unwrap_err();
        assert!(
            err.to_string().contains("burrow-broken"),
            "error should name the file, got: {err}"
        );
        std::fs::remove_file(&path).ok();
    }
}
