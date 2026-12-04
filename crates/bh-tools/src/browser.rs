use std::{
    fmt::Write as _,
    io::{Read as _, Write as _},
    net::TcpStream,
    path::PathBuf,
    time::Duration,
};

use headless_chrome::{Browser, LaunchOptions};
use serde_json::Value;

use crate::guard::ToolError;

const MAX_TEXT: usize = 20_000;

pub fn run(name: &str, args: &Value) -> Result<String, ToolError> {
    if name == "browser_attach" {
        return attach(args);
    }
    let url = string(args, "url")?;
    let browser = launch()?;
    let tab = browser
        .new_tab()
        .map_err(|error| failed(format!("a browser tab could not open: {error}")))?;
    tab.navigate_to(&url)
        .map_err(|error| failed(format!("{url} could not be opened: {error}")))?;
    tab.wait_until_navigated()
        .map_err(|error| failed(format!("{url} did not finish loading: {error}")))?;
    match name {
        "browser_open" | "browser_read" => Ok(page_text(&tab)),
        "browser_click" => {
            let selector = string(args, "selector")?;
            let element = tab
                .find_element(&selector)
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .map_err(|error| failed(format!("{selector} could not be clicked: {error}")))?;
            std::thread::sleep(Duration::from_millis(400));
            Ok(page_text(&tab))
        }
        "browser_fill" => {
            let selector = string(args, "selector")?;
            let text = string(args, "text")?;
            let element = tab
                .find_element(&selector)
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .map_err(|error| failed(format!("{selector} could not be focused: {error}")))?;
            element
                .type_into(&text)
                .map_err(|error| failed(format!("text could not be typed: {error}")))?;
            if args.get("submit").and_then(Value::as_bool) == Some(true) {
                tab.press_key("Enter")
                    .map_err(|error| failed(format!("Enter could not be pressed: {error}")))?;
                std::thread::sleep(Duration::from_millis(500));
            }
            Ok(page_text(&tab))
        }
        "browser_evaluate" => {
            let script = string(args, "script")?;
            let result = tab
                .evaluate(&script, true)
                .map_err(|error| failed(format!("the script failed: {error}")))?;
            Ok(describe(result.value.as_ref()))
        }
        _ => Err(failed(format!("there is no browser tool named {name}"))),
    }
}

#[allow(clippy::too_many_lines)]
fn attach(args: &Value) -> Result<String, ToolError> {
    let port = args
        .get("port")
        .and_then(Value::as_u64)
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
    let browser = Browser::connect(websocket.to_owned()).map_err(|error| {
        failed(format!(
            "Chrome on port {port} could not be attached: {error}"
        ))
    })?;
    let tabs = browser
        .get_tabs()
        .lock()
        .map_err(|_| failed("the attached tab list is poisoned"))?
        .clone();
    if tabs.is_empty() {
        return Ok("the attached browser has no open pages".to_owned());
    }
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    if action == "list" {
        let mut out = String::new();
        for tab in &tabs {
            let title = tab.get_title().unwrap_or_default();
            let url = tab.get_url();
            let _ = writeln!(out, "{title}\n    {url}");
        }
        return Ok(out);
    }
    let wanted = args
        .get("match")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase();
    let tab = tabs
        .iter()
        .find(|tab| {
            wanted.is_empty()
                || tab.get_url().to_lowercase().contains(&wanted)
                || tab
                    .get_title()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&wanted)
        })
        .ok_or_else(|| failed(format!("no attached page matches {wanted}")))?;
    match action {
        "read" => Ok(page_text(tab)),
        "navigate" => {
            let url = string(args, "url")?;
            tab.navigate_to(&url)
                .map_err(|error| failed(format!("{url} could not be opened: {error}")))?;
            tab.wait_until_navigated()
                .map_err(|error| failed(format!("{url} did not finish loading: {error}")))?;
            Ok(page_text(tab))
        }
        "click" => {
            let selector = string(args, "selector")?;
            let element = tab
                .find_element(&selector)
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .map_err(|error| failed(format!("{selector} could not be clicked: {error}")))?;
            std::thread::sleep(Duration::from_millis(400));
            Ok(page_text(tab))
        }
        "fill" => {
            let selector = string(args, "selector")?;
            let text = string(args, "text")?;
            let element = tab
                .find_element(&selector)
                .map_err(|_| failed(format!("no element matches {selector}")))?;
            element
                .click()
                .map_err(|error| failed(format!("{selector} could not be focused: {error}")))?;
            element
                .type_into(&text)
                .map_err(|error| failed(format!("text could not be typed: {error}")))?;
            if args.get("submit").and_then(Value::as_bool) == Some(true) {
                tab.press_key("Enter")
                    .map_err(|error| failed(format!("Enter could not be pressed: {error}")))?;
                std::thread::sleep(Duration::from_millis(500));
            }
            Ok(page_text(tab))
        }
        "evaluate" => {
            let script = string(args, "script")?;
            let result = tab
                .evaluate(&script, true)
                .map_err(|error| failed(format!("the script failed: {error}")))?;
            Ok(describe(result.value.as_ref()))
        }
        other => Err(failed(format!(
            "action must be list, read, navigate, click, fill or evaluate, not {other}"
        ))),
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

fn page_text(tab: &headless_chrome::Tab) -> String {
    let title = tab.get_title().unwrap_or_default();
    let url = tab.get_url();
    let text = tab
        .evaluate(
            "document.body ? document.body.innerText : document.documentElement.innerText",
            false,
        )
        .ok()
        .map_or_else(String::new, |object| describe(object.value.as_ref()));
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let kept: String = text.chars().take(MAX_TEXT).collect();
    format!("{title}\n{url}\n\n{kept}")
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

fn launch() -> Result<Browser, ToolError> {
    let path = browser_path();
    let mut builder = LaunchOptions::default_builder();
    if let Some(path) = path {
        builder.path(Some(path));
    }
    let options = builder
        .headless(true)
        .sandbox(false)
        .build()
        .map_err(|error| failed(format!("the browser could not be configured: {error}")))?;
    Browser::new(options).map_err(|error| {
        failed(format!(
            "the built-in browser needs Microsoft Edge or Chrome: {error}"
        ))
    })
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

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "starts a real headless browser"]
    fn a_page_can_be_opened() {
        let output = super::run(
            "browser_open",
            &serde_json::json!({ "url": "https://example.com" }),
        )
        .unwrap();
        assert!(output.contains("Example"), "{output}");
    }
}
