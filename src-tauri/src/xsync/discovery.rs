//! Discovery for X's ESM/Relay frontend. Public modules are parsed as text,
//! never executed; session cookies are never sent to the static CDN.

use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::time::{Duration, Instant};

use reqwest::Url;

use super::{QuerySpec, XError, UA};

const MAX_MODULES: usize = 48;
const MAX_MODULE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;
const DISCOVERY_TIME: Duration = Duration::from_secs(60);

fn allowed_module(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("abs.twimg.com")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/x-web/x-web/")
        && url.path().ends_with(".js")
        && url.query().is_none()
        && url.fragment().is_none()
}

pub(super) fn entry_module(html: &str) -> Option<Url> {
    let html = html.replace("\\/", "/");
    let re =
        regex::Regex::new(r"https://abs\.twimg\.com/x-web/x-web/entry-client-[A-Za-z0-9_-]+\.js")
            .unwrap();
    re.find(&html)
        .and_then(|m| Url::parse(m.as_str()).ok())
        .filter(allowed_module)
}

fn operation_name(operation: &str) -> &str {
    match operation {
        "Bookmarks" => "BookmarkTimeline",
        "BookmarkFoldersSlice" => "HistoryFoldersQuery",
        "BookmarkFolderTimeline" => "bookmarkCollectionQuery",
        name => name,
    }
}

fn query_spec(chunk: &str, operation: &str) -> Option<QuerySpec> {
    let name = operation_name(operation);
    let re = regex::Regex::new(&format!(
        r#"params:\s*\{{\s*id:\s*[`"']([A-Za-z0-9_-]+)[`"'],\s*metadata:\s*\{{\s*\}},\s*name:\s*[`"']{}[`"']"#,
        regex::escape(name)
    ))
    .ok()?;
    // Prefer a full descriptor over a preload-only descriptor. The former
    // carries Relay's required provider variables.
    let provider_re = regex::Regex::new(r"__relay_internal__pv__[a-z0-9_]+").unwrap();
    let mut spec = None;
    for cap in re.captures_iter(chunk) {
        let tail = &chunk[cap.get(0)?.end()..];
        let descriptor_end = tail.find("}}}").unwrap_or(tail.len()).min(4_000);
        let mut end = descriptor_end;
        while !tail.is_char_boundary(end) {
            end -= 1;
        }
        let mut variables: Vec<String> = provider_re
            .find_iter(&tail[..end])
            .map(|m| m.as_str().to_owned())
            .collect();
        variables.sort();
        variables.dedup();
        let candidate = QuerySpec {
            query_id: cap[1].to_owned(),
            feature_switches: Vec::new(),
            operation_name: Some(name.to_owned()),
            relay_variables: variables,
        };
        if !candidate.relay_variables.is_empty() {
            return Some(candidate);
        }
        spec = Some(candidate);
    }
    spec
}

/// Follow static imports and route loaders near the requested operation.
/// Hashed filenames carry no semantic names, so scanning filenames alone no
/// longer works. Avoid traversing every unrelated lazy route in the app.
fn module_refs(base: &Url, chunk: &str, operations: &[&str]) -> Vec<Url> {
    let static_re =
        regex::Regex::new(r#"(?:\bfrom\s*|\bimport\s*)["'`]([^"'`]+\.js)["'`]"#).unwrap();
    let dynamic_re = regex::Regex::new(r#"\bimport\s*\(\s*["'`]([^"'`]+\.js)["'`]"#).unwrap();
    let mut refs: Vec<&str> = static_re
        .captures_iter(chunk)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    for cap in dynamic_re.captures_iter(chunk) {
        let m = cap.get(0).unwrap();
        let mut start = m.start().saturating_sub(350);
        let mut end = (m.end() + 650).min(chunk.len());
        while !chunk.is_char_boundary(start) {
            start += 1;
        }
        while !chunk.is_char_boundary(end) {
            end -= 1;
        }
        let context = chunk[start..end].to_ascii_lowercase();
        let relevant = operations.iter().any(|op| {
            if op.starts_with("Bookmark") {
                context.contains("/i/history") || context.contains("bookmark")
            } else {
                context.contains(&op.to_ascii_lowercase())
            }
        });
        if relevant {
            refs.push(cap.get(1).unwrap().as_str());
        }
    }
    let mut seen = HashSet::new();
    refs.into_iter()
        .filter_map(|r| base.join(r).ok())
        .filter(allowed_module)
        .filter(|u| seen.insert(u.to_string()))
        .collect()
}

pub(super) fn discover(entry: Url, operations: &[&str]) -> Result<Vec<QuerySpec>, XError> {
    let http = reqwest::blocking::Client::builder()
        .user_agent(UA)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| XError::Http(e.to_string()))?;
    let deadline = Instant::now() + DISCOVERY_TIME;
    let mut queue = VecDeque::from([entry]);
    let mut visited = HashSet::new();
    let mut found = vec![None; operations.len()];
    let mut total = 0;
    while let Some(url) = queue.pop_front() {
        if visited.len() >= MAX_MODULES || total >= MAX_TOTAL_BYTES || Instant::now() >= deadline {
            break;
        }
        if !allowed_module(&url) || !visited.insert(url.to_string()) {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(mut response) = http
            .get(url.clone())
            .timeout(remaining.min(Duration::from_secs(12)))
            .send()
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let mut body = Vec::new();
        if response
            .by_ref()
            .take(MAX_MODULE_BYTES + 1)
            .read_to_end(&mut body)
            .is_err()
            || body.len() as u64 > MAX_MODULE_BYTES
        {
            continue;
        }
        total += body.len();
        if total > MAX_TOTAL_BYTES {
            break;
        }
        let Ok(chunk) = String::from_utf8(body) else {
            continue;
        };
        for (i, operation) in operations.iter().enumerate() {
            if found[i].is_none() {
                found[i] = query_spec(&chunk, operation);
            }
        }
        if found.iter().all(Option::is_some) {
            return Ok(found.into_iter().flatten().collect());
        }
        let missing: Vec<&str> = operations
            .iter()
            .enumerate()
            .filter_map(|(i, op)| found[i].is_none().then_some(*op))
            .collect();
        queue.extend(
            module_refs(&url, &chunk, &missing)
                .into_iter()
                .filter(|u| !visited.contains(u.as_str())),
        );
    }
    let missing: Vec<&str> = operations
        .iter()
        .enumerate()
        .filter_map(|(i, op)| found[i].is_none().then_some(*op))
        .collect();
    Err(XError::Discovery(format!(
        "no Relay query for {missing:?} after {} public modules",
        visited.len()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_esm_entry_and_rejects_untrusted_modules() {
        let entry = entry_module(r#"<script type="module">import "https://abs.twimg.com/x-web/x-web/entry-client-build.js"</script>"#).unwrap();
        let script = r#"import{x}from"./assets/core.js";import(`./assets/bookmarks.js`);route(`/i/history/`);import(`https://evil.test/steal.js`);import 'https://abs.twimg.com.evil.test/x-web/x-web/x.js';import 'https://abs.twimg.com/x-web/xchat/x.js';import 'http://abs.twimg.com/x-web/x-web/x.js';import 'https://abs.twimg.com/x-web/x-web/x.js?token=secret';"#;
        let refs = module_refs(&entry, script, &["Bookmarks"]);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].path(), "/x-web/x-web/assets/core.js");
        assert_eq!(refs[1].path(), "/x-web/x-web/assets/bookmarks.js");
        assert!(entry_module("https://evil.test/entry-client-build.js").is_none());
    }

    #[test]
    fn relay_descriptor_keeps_its_own_id_and_provider_variables() {
        let chunk = "params:{id:`wrong`,metadata:{},name:`OtherQuery`,operationKind:`query`,text:null}}}params:{id:`right`,metadata:{},name:`BookmarkTimeline`,operationKind:`query`,text:null,providedVariables:{__relay_internal__pv__loggedin:a,__relay_internal__pv__media:b}}}}params:{id:`next`,metadata:{},name:`Next`,providedVariables:{__relay_internal__pv__unrelated:c}}}";
        let spec = query_spec(chunk, "Bookmarks").unwrap();
        assert_eq!(spec.query_id, "right");
        assert_eq!(spec.operation_name.as_deref(), Some("BookmarkTimeline"));
        assert_eq!(
            spec.relay_variables,
            [
                "__relay_internal__pv__loggedin",
                "__relay_internal__pv__media"
            ]
        );
        assert!(query_spec(chunk, "BookmarkFolderTimeline").is_none());
    }
}
