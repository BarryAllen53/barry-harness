use std::{
    fmt::Write as _,
    io::{Read as _, Write as _},
    net::TcpStream,
    path::PathBuf,
    sync::{Arc, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use chromiumoxide::{Browser, BrowserConfig, Page};
use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::Mutex;
use tokio_util::task::AbortOnDropHandle;

use crate::guard::ToolError;

const MAX_TEXT: usize = 20_000;
const NAV_TIMEOUT: Duration = Duration::from_secs(15);

struct Session {
    browser: Browser,
    page: Page,
    url: String,
    handler: AbortOnDropHandle<()>,
    profile: Option<tempfile::TempDir>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let Some(profile) = self.profile.take() else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(move || remove_profile(profile.path()));
        } else {
            remove_profile(profile.path());
        }
    }
}

fn remove_profile(profile: &std::path::Path) {
    for delay in [0, 25, 75, 150, 300, 600] {
        std::thread::sleep(Duration::from_millis(delay));
        match std::fs::remove_dir_all(profile) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {}
        }
    }
}

pub async fn shutdown() {
    let slots = std::mem::take(&mut *sessions().lock().unwrap_or_else(PoisonError::into_inner));
    futures_util::future::join_all(slots.into_iter().map(|(_, slot)| async move {
        if let Ok(mut guard) = slot.try_lock()
            && let Some(mut session) = guard.take()
        {
            let _ = session.browser.kill().await;
            if let Some(profile) = session.profile.take() {
                let _ = tokio::task::spawn_blocking(move || remove_profile(profile.path())).await;
            }
        }
    }))
    .await;
}

type Slot = Arc<Mutex<Option<Session>>>;
type Sessions = std::sync::Mutex<std::collections::VecDeque<(String, Slot)>>;

fn sessions() -> &'static Sessions {
    static SESSIONS: OnceLock<Sessions> = OnceLock::new();
    SESSIONS.get_or_init(Sessions::default)
}

fn slot(scope: &str) -> Result<Slot, ToolError> {
    let mut all = sessions().lock().unwrap_or_else(PoisonError::into_inner);
    let entry = if let Some(i) = all.iter().position(|(id, _)| id == scope) {
        all.remove(i)
            .ok_or_else(|| failed("browser session disappeared"))?
    } else {
        if all.len() >= 8 {
            let idle = all
                .iter()
                .position(|(_, slot)| Arc::strong_count(slot) == 1)
                .ok_or_else(|| failed("all browser sessions are busy"))?;
            all.remove(idle);
        }
        (scope.to_owned(), Slot::default())
    };
    let slot = entry.1.clone();
    all.push_back(entry);
    Ok(slot)
}

pub fn reset(scope: &str) {
    sessions()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|(id, _)| id != scope);
}

pub async fn run(scope: &str, name: &str, args: &Value) -> Result<String, ToolError> {
    if name == "browser_attach" {
        return attach(args).await;
    }
    let slot = slot(scope)?;
    let mut guard = slot.lock().await;
    let held = ensure_page(&mut guard, args).await?;
    let outcome = match name {
        "browser_open" | "browser_read" => Ok(page_text(&held.page).await),
        "browser_click" => {
            let selector = string(args, "selector")?;
            let element = held
                .page
                .find_element(selector.as_str())
                .await
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .await
                .map_err(|error| failed(format!("{selector} could not be clicked: {error}")))?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            wait_ready(&held.page, &selector).await?;
            Ok(page_text(&held.page).await)
        }
        "browser_fill" => {
            let selector = string(args, "selector")?;
            let text = string(args, "text")?;
            let element = held
                .page
                .find_element(selector.as_str())
                .await
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .await
                .map_err(|error| failed(format!("{selector} could not be focused: {error}")))?;
            element
                .type_str(text.as_str())
                .await
                .map_err(|error| failed(format!("text could not be typed: {error}")))?;
            if crate::flag_arg(args, "submit") {
                element
                    .press_key("Enter")
                    .await
                    .map_err(|error| failed(format!("Enter could not be pressed: {error}")))?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                wait_ready(&held.page, &selector).await?;
            }
            Ok(page_text(&held.page).await)
        }
        "browser_evaluate" => {
            let script = string(args, "script")?;
            let result = held
                .page
                .evaluate(script.as_str())
                .await
                .map_err(|error| failed(format!("the script failed: {error}")))?;
            Ok(describe(result.value()))
        }
        _ => Err(failed(format!("there is no browser tool named {name}"))),
    };
    if let Ok(Some(current)) = held.page.url().await {
        held.url = current;
    }
    outcome
}

#[allow(clippy::too_many_lines)]
async fn inspect_page(page: &Page, action: &str, args: &Value) -> Result<String, ToolError> {
    use chromiumoxide::cdp::{
        browser_protocol::{
            accessibility::GetFullAxTreeParams,
            emulation::{ClearDeviceMetricsOverrideParams, SetDeviceMetricsOverrideParams},
        },
        js_protocol::runtime::GetHeapUsageParams,
    };
    let protocol_error = |error| failed(format!("browser {action} failed: {error}"));
    match action {
        "viewport" => {
            let dimension = |key: &str| {
                args[key]
                    .as_i64()
                    .filter(|value| (1..=4096).contains(value))
                    .ok_or_else(|| failed(format!("{key} must be an integer between 1 and 4096")))
            };
            let width = dimension("width")?;
            let height = dimension("height")?;
            let mobile = args
                .get("mobile")
                .map_or(Some(false), Value::as_bool)
                .ok_or_else(|| failed("mobile must be a boolean"))?;
            page.execute(SetDeviceMetricsOverrideParams::new(
                width, height, 1.0, mobile,
            ))
            .await
            .map_err(protocol_error)?;
            Ok(format!(
                "viewport set to {width} by {height}, mobile: {mobile}"
            ))
        }
        "reset_viewport" => {
            page.execute(ClearDeviceMetricsOverrideParams::default())
                .await
                .map_err(protocol_error)?;
            Ok("viewport override cleared".into())
        }
        "heap" => {
            let usage = page
                .execute(GetHeapUsageParams::default())
                .await
                .map_err(protocol_error)?
                .result;
            Ok(serde_json::json!({"usedBytes":usage.used_size,"allocatedBytes":usage.total_size,"backingStorageBytes":usage.backing_storage_size}).to_string())
        }
        "accessibility" => {
            let tree = page
                .execute(GetFullAxTreeParams::builder().depth(12).build())
                .await
                .map_err(protocol_error)?
                .result;
            let mut output = String::from("Accessibility tree (depth limit 12)\n");
            for node in tree.nodes.into_iter().filter(|node| !node.ignored) {
                let entry =
                    serde_json::to_value(node).map_err(|error| failed(error.to_string()))?;
                let line = serde_json::json!({"id":entry["nodeId"],"parent":entry["parentId"],"role":entry["role"]["value"],"name":entry["name"]["value"]}).to_string();
                if output.len() + line.len() > MAX_TEXT {
                    output.push_str("[truncated]");
                    break;
                }
                let _ = writeln!(output, "{line}");
            }
            Ok(output)
        }
        _ => Err(failed("unknown inspection action")),
    }
}
#[allow(clippy::too_many_lines)]
async fn attach(args: &Value) -> Result<String, ToolError> {
    let port = args
        .get("port")
        .and_then(crate::lenient_u64)
        .unwrap_or(9_222)
        .clamp(1, 65_535);
    let version = http_get(port, "/json/version")?;
    let version: Value = serde_json::from_str(&version)
        .map_err(|error| failed(format!("Chrome debug JSON is unreadable: {error}")))?;
    let websocket = version
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            failed(format!(
                "Chrome on port {port} did not expose a browser websocket; start it with --remote-debugging-port={port}"
            ))
        })?;
    let (browser, mut handler) = Browser::connect(websocket.to_owned())
        .await
        .map_err(|error| {
            failed(format!(
                "Chrome on port {port} could not be attached: {error}"
            ))
        })?;
    let _handler = AbortOnDropHandle::new(tokio::spawn(async move {
        while handler.next().await.is_some() {}
    }));
    let pages = browser.pages().await.map_err(|error| {
        failed(format!(
            "the attached browser pages could not be listed: {error}"
        ))
    })?;
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    if action == "new_tab" {
        let url = string(args, "url")?;
        check_url(&url)?;
        let page = browser
            .new_page(url.as_str())
            .await
            .map_err(|e| failed(format!("cannot open tab: {e}")))?;
        return Ok(format!(
            "tab_id: {}\n{}",
            page.target_id().as_ref(),
            page_text(&page).await
        ));
    }
    if pages.is_empty() {
        return Ok("the attached browser has no open pages".to_owned());
    }
    if action == "list" {
        let mut out = String::new();
        for page in &pages {
            let title = page.get_title().await.ok().flatten().unwrap_or_default();
            let url = page.url().await.ok().flatten().unwrap_or_default();
            let _ = writeln!(out, "[{}] {title}\n    {url}", page.target_id().as_ref());
        }
        return Ok(out);
    }
    let id = crate::optional_string(args, "tab_id")?;
    let wanted = crate::optional_string(args, "match")?
        .unwrap_or_default()
        .to_lowercase();
    if action == "close" && id.is_none() {
        return Err(failed("close requires an explicit tab_id"));
    }
    let mut selected = None;
    for page in pages {
        let matches = if let Some(id) = &id {
            page.target_id().as_ref() == id.as_str()
        } else {
            wanted.is_empty()
                || page
                    .url()
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&wanted)
                || page
                    .get_title()
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&wanted)
        };
        if matches && selected.replace(page).is_some() {
            return Err(failed("multiple tabs match; list tabs and provide tab_id"));
        }
    }
    let page = selected.ok_or_else(|| failed("no matching tab; list tabs again"))?;
    match action {
        "accessibility" | "heap" | "viewport" | "reset_viewport" => {
            inspect_page(&page, action, args).await
        }
        "close" => {
            page.close()
                .await
                .map_err(|e| failed(format!("cannot close tab: {e}")))?;
            Ok("tab closed".to_owned())
        }
        "focus" | "reload" => {
            if action == "focus" {
                page.bring_to_front().await
            } else {
                page.reload().await
            }
            .map_err(|e| failed(format!("{action} failed: {e}")))?;
            wait_ready(&page, action).await?;
            Ok(page_text(&page).await)
        }
        "hover" | "scroll" | "press" | "wait_for" => {
            let selector = string(args, "selector")?;
            let deadline = Instant::now() + Duration::from_secs(10);
            let element = loop {
                match page.find_element(selector.as_str()).await {
                    Ok(element) => break element,
                    Err(_) if action == "wait_for" && Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                    Err(e) => return Err(failed(format!("cannot find {selector}: {e}"))),
                }
            };
            match action {
                "hover" => element.hover().await.map(|_| ()),
                "scroll" => element.scroll_into_view().await.map(|_| ()),
                "press" => element
                    .focus()
                    .await
                    .map_err(|e| failed(format!("cannot focus: {e}")))?
                    .press_key(string(args, "key")?.as_str())
                    .await
                    .map(|_| ()),
                _ => Ok(()),
            }
            .map_err(|e| failed(format!("{action} failed: {e}")))?;
            Ok(page_text(&page).await)
        }
        "back" | "forward" | "performance" | "snapshot" | "network" => {
            let script = match action {
                "back" => "history.back()",
                "forward" => "history.forward()",
                "performance" => {
                    "JSON.stringify({navigation:performance.getEntriesByType('navigation').map(n=>({dom:n.domContentLoadedEventEnd,load:n.loadEventEnd,ttfb:n.responseStart})),paint:performance.getEntriesByType('paint')})"
                }
                "network" => {
                    "JSON.stringify(performance.getEntriesByType('resource').slice(-100).map(r=>({path:r.name.split(/[?#]/)[0].slice(0,200),ms:r.duration,bytes:r.transferSize,status:r.responseStatus})))"
                }
                _ => {
                    "JSON.stringify(Array.from(document.querySelectorAll('button,a,input,select,textarea,[role],[tabindex]')).filter(e=>e.getClientRects().length).slice(0,200).map(e=>({tag:e.localName,role:e.getAttribute('role'),name:(e.getAttribute('aria-label')||e.labels?.[0]?.innerText||e.innerText||e.title||'').slice(0,120),disabled:!!e.disabled,focused:e===document.activeElement})))"
                }
            };
            let result = page
                .evaluate(script)
                .await
                .map_err(|e| failed(format!("{action} failed: {e}")))?;
            if matches!(action, "back" | "forward") {
                return Ok("history navigation requested; read the tab to verify".to_owned());
            }
            Ok(describe(result.value()))
        }
        "read" => Ok(page_text(&page).await),
        "navigate" => {
            let url = string(args, "url")?;
            check_url(&url)?;
            page.goto(url.clone())
                .await
                .map_err(|error| failed(format!("{url} could not be opened: {error}")))?;
            wait_ready(&page, &url).await?;
            Ok(page_text(&page).await)
        }
        "click" => {
            let selector = string(args, "selector")?;
            let element = page
                .find_element(selector.as_str())
                .await
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .await
                .map_err(|error| failed(format!("{selector} could not be clicked: {error}")))?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            wait_ready(&page, &selector).await?;
            Ok(page_text(&page).await)
        }
        "fill" => {
            let selector = string(args, "selector")?;
            let text = string(args, "text")?;
            let element = page
                .find_element(selector.as_str())
                .await
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .await
                .map_err(|error| failed(format!("{selector} could not be focused: {error}")))?;
            element
                .type_str(text.as_str())
                .await
                .map_err(|error| failed(format!("text could not be typed: {error}")))?;
            if crate::flag_arg(args, "submit") {
                element
                    .press_key("Enter")
                    .await
                    .map_err(|error| failed(format!("Enter could not be pressed: {error}")))?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                wait_ready(&page, &selector).await?;
            }
            Ok(page_text(&page).await)
        }
        "evaluate" => {
            let script = string(args, "script")?;
            let result = page
                .evaluate(script.as_str())
                .await
                .map_err(|error| failed(format!("the script failed: {error}")))?;
            Ok(describe(result.value()))
        }
        other => Err(failed(format!("unknown browser action: {other}"))),
    }
}

async fn launch() -> Result<Session, ToolError> {
    let profile = tempfile::Builder::new()
        .prefix("barry-browser-")
        .tempdir()
        .map_err(|e| failed(format!("could not create a browser profile: {e}")))?;
    let mut builder = BrowserConfig::builder()
        .user_data_dir(profile.path())
        .no_sandbox()
        .new_headless_mode()
        .arg("--hide-scrollbars");
    if let Some(path) = browser_path() {
        builder = builder.chrome_executable(path);
    }
    let config = builder
        .build()
        .map_err(|error| failed(format!("the browser could not be configured: {error}")))?;
    let (browser, mut handler) = Browser::launch(config).await.map_err(|error| {
        failed(format!(
            "the built-in browser needs Microsoft Edge or Chrome: {error}"
        ))
    })?;
    let handler = AbortOnDropHandle::new(tokio::spawn(async move {
        while handler.next().await.is_some() {}
    }));
    let page = browser
        .new_page("about:blank")
        .await
        .map_err(|error| failed(format!("a browser tab could not open: {error}")))?;
    Ok(Session {
        browser,
        page,
        handler,
        profile: Some(profile),
        url: String::new(),
    })
}

async fn wait_ready(page: &Page, label: &str) -> Result<(), ToolError> {
    let started = Instant::now();
    let mut last_error = String::new();
    loop {
        if started.elapsed() > NAV_TIMEOUT {
            let detail = if last_error.is_empty() {
                String::new()
            } else {
                format!(" Last error: {last_error}")
            };
            return Err(failed(format!(
                "{label} did not finish loading within {} seconds; the page may stream forever or block automation.{detail} Try browser_attach for a real browser or web_fetch for static text.",
                NAV_TIMEOUT.as_secs()
            )));
        }
        match page.evaluate("document.readyState").await {
            Ok(result) => {
                if result.into_value::<String>().ok().as_deref() == Some("complete") {
                    return Ok(());
                }
            }
            Err(error) => last_error = error.to_string(),
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

fn http_get(port: u64, path: &str) -> Result<String, ToolError> {
    let address = format!("127.0.0.1:{port}");
    let mut stream = TcpStream::connect(&address).map_err(|error| {
        failed(format!(
            "nothing is listening on {address}: {error}; start Chrome or Edge with --remote-debugging-port={port}"
        ))
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .map_err(|error| failed(format!("the debug endpoint could not be asked: {error}")))?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|error| failed(format!("the debug endpoint did not answer: {error}")))?;
    response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .ok_or_else(|| failed("the debug endpoint returned no body"))
}

async fn page_text(page: &Page) -> String {
    let title = page.get_title().await.ok().flatten().unwrap_or_default();
    let url = page.url().await.ok().flatten().unwrap_or_default();
    let text = page
        .evaluate("document.body ? document.body.innerText : document.documentElement.innerText")
        .await
        .ok()
        .and_then(|result| result.into_value::<String>().ok())
        .unwrap_or_default();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let kept: String = text.chars().take(MAX_TEXT).collect();
    let note = if kept.len() < text.len() {
        format!("\n\n[the page text was cut at {MAX_TEXT} characters]")
    } else {
        String::new()
    };
    format!("{title}\n{url}\n\n{kept}{note}")
}

fn check_url(raw: &str) -> Result<(), ToolError> {
    let denied = |message: String| ToolError::new(bh_types::ErrorCode::PolicyDenied, message);
    let url = reqwest::Url::parse(raw)
        .map_err(|error| failed(format!("{raw} is not a usable address: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(denied(
            "the browser opens only http and https addresses".to_owned(),
        ));
    }
    let host = url
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let link_local = host == "metadata.google.internal"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| match address {
                std::net::IpAddr::V4(address) => address.is_link_local(),
                std::net::IpAddr::V6(address) => {
                    address.segments()[0] & 0xffc0 == 0xfe80
                        || address
                            .to_ipv4_mapped()
                            .is_some_and(|mapped| mapped.is_link_local())
                }
            });
    if link_local {
        return Err(denied(format!(
            "{host} is a link-local or cloud metadata address, so the browser does not open it"
        )));
    }
    if let crate::egress::Verdict::Denied(reason) = crate::egress::check(&host) {
        return Err(denied(reason));
    }
    Ok(())
}

fn describe(value: Option<&serde_json::Value>) -> String {
    value.map_or_else(
        || "null".to_owned(),
        |value| {
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
        },
    )
}

fn browser_path() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

fn string(args: &Value, key: &str) -> Result<String, ToolError> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| failed(format!("{key} must be a non-empty string")))
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolFailed, message)
}

async fn ensure_page<'a>(
    guard: &'a mut Option<Session>,
    args: &Value,
) -> Result<&'a mut Session, ToolError> {
    let url = string(args, "url")?;
    check_url(&url)?;
    if guard
        .as_ref()
        .is_some_and(|session| session.handler.is_finished())
    {
        *guard = None;
    }
    if guard.is_none() {
        *guard = Some(launch().await?);
    }
    let held = guard
        .as_mut()
        .expect("the browser session was just ensured");
    if held.url != url {
        held.page
            .goto(url.clone())
            .await
            .map_err(|error| failed(format!("{url} could not be opened: {error}")))?;
        held.url.clone_from(&url);
        wait_ready(&held.page, &url).await?;
    }
    Ok(held)
}

pub async fn screenshot(scope: &str, args: &Value) -> Result<crate::ToolMedia, ToolError> {
    let slot = slot(scope)?;
    let mut guard = slot.lock().await;
    let held = ensure_page(&mut guard, args).await?;
    let bytes = held
        .page
        .screenshot(chromiumoxide::page::ScreenshotParams::default())
        .await
        .map_err(|e| failed(format!("capture failed: {e}")))?;
    drop(guard);
    let (media_type, data) =
        tokio::task::spawn_blocking(move || crate::image_fit::normalize(&bytes))
            .await
            .map_err(|e| failed(e.to_string()))?
            .map_err(failed)?;
    Ok(crate::ToolMedia { media_type, data })
}

#[cfg(test)]
mod tests {
    use super::check_url;

    #[test]
    fn sessions_are_isolated_and_reset_independently() {
        let a = super::slot("scope-a").unwrap();
        let b = super::slot("scope-b").unwrap();
        assert!(!std::sync::Arc::ptr_eq(&a, &b));
        super::reset("scope-a");
        assert!(std::sync::Arc::ptr_eq(&b, &super::slot("scope-b").unwrap()));
        assert!(!std::sync::Arc::ptr_eq(
            &a,
            &super::slot("scope-a").unwrap()
        ));
        super::reset("scope-a");
        super::reset("scope-b");
    }

    #[test]
    fn only_web_addresses_outside_the_metadata_range_are_opened() {
        assert!(check_url("https://example.com/page").is_ok());
        assert!(check_url("http://localhost:3000").is_ok());
        assert!(check_url("file:///C:/Users/someone/secret.txt").is_err());
        assert!(check_url("javascript:alert(1)").is_err());
        assert!(check_url("chrome://settings").is_err());
        assert!(check_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(check_url("http://[::ffff:169.254.169.254]/").is_err());
        assert!(check_url("http://[fe80::1]/").is_err());
        assert!(check_url("not a url").is_err());
    }

    #[tokio::test]
    #[ignore = "starts a real headless browser"]
    async fn a_page_can_be_opened_and_reused() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let _server = super::AbortOnDropHandle::new(tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut request = [0; 2048];
                    if client.read(&mut request).await.is_ok() {
                        let _=client.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<body>Initial</body>").await;
                    }
                });
            }
        }));
        let args = serde_json::json!({"url":url,"script":"localStorage.setItem('key','private'); document.body.innerText='Changed'"});
        super::run("browser-test", "browser_evaluate", &args)
            .await
            .unwrap();
        let again = super::run("browser-test", "browser_read", &args)
            .await
            .unwrap();
        assert!(again.contains("Changed"), "{again}");
        let check =
            serde_json::json!({"url":url,"script":"localStorage.getItem('key') || 'isolated'"});
        let other = super::run("browser-other", "browser_evaluate", &check)
            .await
            .unwrap();
        assert!(other.contains("isolated"), "{other}");
        let mut profiles = Vec::new();
        for name in ["browser-test", "browser-other"] {
            let slot = super::slot(name).unwrap();
            let guard = slot.lock().await;
            let page = &guard.as_ref().unwrap().page;
            let viewport = serde_json::json!({"width":375,"height":812,"mobile":true});
            assert!(super::inspect_page(page, "viewport", &args).await.is_err());
            super::inspect_page(page, "viewport", &viewport)
                .await
                .unwrap();
            assert!(
                super::inspect_page(page, "accessibility", &args)
                    .await
                    .unwrap()
                    .contains("RootWebArea")
            );
            assert!(
                super::inspect_page(page, "heap", &args)
                    .await
                    .unwrap()
                    .contains("usedBytes")
            );
            super::inspect_page(page, "reset_viewport", &args)
                .await
                .unwrap();
            profiles.push(
                guard
                    .as_ref()
                    .unwrap()
                    .profile
                    .as_ref()
                    .unwrap()
                    .path()
                    .to_owned(),
            );
        }
        super::shutdown().await;
        for _ in 0..60 {
            if profiles.iter().all(|path| !path.exists()) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("browser profiles were not removed");
    }
}
