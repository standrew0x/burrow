//! Shows a Behance project in its own window and reads the media list there.
//!
//! The window is an ordinary, visible browser window. If Behance asks the
//! visitor something, such as to sign in for a mature project, the person at
//! the computer answers it and Burrow waits.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use super::Project;
use crate::error::{Error, Result};

/// Long enough to sign in by hand.
const PATIENCE: Duration = Duration::from_secs(180);
const POLL: Duration = Duration::from_millis(400);
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// Gives the project's JSON once the page has loaded, and `null` until then.
const READ_STATE: &str = "(() => {
  const state = document.getElementById('beconfig-store_state');
  return state && document.readyState !== 'loading' ? state.textContent : null;
})()";

/// Closes the window on every way out of [`read_project`].
struct CloseOnDrop(WebviewWindow);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let _ = self.0.destroy();
    }
}

/// Blocks until the project is read, the window is closed, or time runs out.
/// Must not run on the main thread, which has to stay free to draw the window.
pub fn read_project(app: &AppHandle, link: &reqwest::Url) -> Result<Project> {
    // A window is destroyed asynchronously, so a label cannot be reused for
    // the next link straight away.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let label = format!("behance-{}", NEXT.fetch_add(1, Ordering::Relaxed));

    let page = super::page_url(link)
        .and_then(|url| reqwest::Url::parse(&url).ok())
        .ok_or_else(|| Error::Link("Paste a link to one Behance project.".into()))?;
    let window = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(page))
        .title("Behance: Burrow is reading this project")
        .inner_size(1100.0, 800.0)
        .on_navigation(stays_on_behance)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()
        .map_err(|e| Error::Link(format!("Burrow could not open a Behance window: {e}")))?;
    let window = CloseOnDrop(window);

    let deadline = Instant::now() + PATIENCE;
    let mut waiting_for_login = false;
    while Instant::now() < deadline {
        if app.get_webview_window(&label).is_none() {
            return Err(Error::Link(
                "The Behance window was closed before the project was read.".into(),
            ));
        }
        if let Some(state) = read_state(&window.0) {
            waiting_for_login = super::needs_login(&state);
            if !waiting_for_login {
                return super::parse_state(link, &state);
            }
        }
        std::thread::sleep(POLL);
    }
    Err(Error::Link(
        if waiting_for_login {
            "This Behance project is marked as mature. Sign in to Behance in the window Burrow opens, then try again."
        } else {
            "Behance took too long to show this project. Please try again."
        }
        .into(),
    ))
}

fn read_state(window: &WebviewWindow) -> Option<Value> {
    let (reply, answer) = mpsc::channel();
    window
        .eval_with_callback(READ_STATE, move |json| {
            let _ = reply.send(json);
        })
        .ok()?;
    // The page is replaced while it loads, which can drop the reply.
    let json = answer.recv_timeout(REPLY_TIMEOUT).ok()?;
    let text: Option<String> = serde_json::from_str(&json).ok()?;
    serde_json::from_str(&text?).ok()
}

/// Behance, and Adobe's sign-in pages.
fn stays_on_behance(url: &tauri::Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| {
            ["behance.net", "adobe.com", "adobelogin.com"]
                .iter()
                .any(|site| host == *site || host.ends_with(&format!(".{site}")))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_cannot_wander_off() {
        let allowed = |url: &str| stays_on_behance(&url.parse().unwrap());
        assert!(allowed("https://www.behance.net/gallery/1"));
        assert!(allowed("https://auth.services.adobe.com/en_US/index.html"));
        assert!(!allowed("http://www.behance.net/gallery/1"));
        assert!(!allowed("https://behance.net.evil.example/"));
        assert!(!allowed("https://notbehance.net/"));
        assert!(!allowed("http://asset.localhost/thumbs"));
    }
}
