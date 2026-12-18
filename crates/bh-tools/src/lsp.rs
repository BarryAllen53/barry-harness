use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    guard::{ToolError, resolve},
    optional_string,
};

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Server {
    program: &'static str,
    args: &'static [&'static str],
    language: &'static str,
}

pub fn run(
    name: &str,
    root: &Path,
    cancel: &tokio_util::sync::CancellationToken,
    args: &Value,
) -> Result<String, ToolError> {
    let raw = optional_string(args, "path")?.unwrap_or_default();
    if raw.is_empty() {
        return Err(invalid("path must point to a source file"));
    }
    let path = resolve(root, &raw)?;
    crate::ignore_file::refuse(root, &path)?;
    if !path.is_file() {
        return Err(invalid(format!("{raw} is not a file")));
    }
    let server = server_for(&path).ok_or_else(|| {
        invalid(
            "no language server is known for this file; supported extensions are .rs, .ts, .tsx, .js, .jsx, .py, .go, .c and .cpp",
        )
    })?;
    let line = number(args, "line").unwrap_or(1).max(1);
    let column = number(args, "column")
        .or_else(|| number(args, "character"))
        .unwrap_or(1)
        .max(1);
    if cancel.is_cancelled() {
        return Err(ToolError::new(
            bh_types::ErrorCode::Cancelled,
            "the language server request was cancelled",
        ));
    }
    let mut client = Client::start(root, server)?;
    let result = match name {
        "lsp_document_symbols" => client
            .document_request("textDocument/documentSymbol", &path, 1, 1, json!({}))
            .map(|result| outline(&result)),
        "lsp_definition" | "lsp_implementation" | "lsp_type_definition" | "lsp_declaration" => {
            let method = match name {
                "lsp_implementation" => "textDocument/implementation",
                "lsp_type_definition" => "textDocument/typeDefinition",
                "lsp_declaration" => "textDocument/declaration",
                _ => "textDocument/definition",
            };
            client.definition(method, &path, line, column)
        }
        "lsp_references" => client.references(
            &path,
            line,
            column,
            args.get("include_declaration")
                .and_then(crate::lenient_bool)
                .unwrap_or(true),
        ),
        "lsp_hover" => client.hover(&path, line, column),
        _ => Err(invalid(format!(
            "there is no language server tool named {name}"
        ))),
    };
    client.stop();
    result
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    responses: Receiver<Value>,
    next_id: u64,
    root: PathBuf,
    opened: bool,
}

impl Client {
    fn start(root: &Path, server: Server) -> Result<Self, ToolError> {
        let mut command = Command::new(bh_process::resolve_program(server.program));
        command
            .args(server.args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        bh_process::quiet_std(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| {
                failed(format!(
                    "the {} language server could not start: {error}. Install {} and make sure it is on PATH.",
                    server.language, server.program
                ))
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| failed("the language server stdin is unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| failed("the language server stdout is unavailable"))?;
        let (sender, responses) = mpsc::channel();
        std::thread::spawn(move || read_loop(stdout, sender));
        let mut client = Self {
            child,
            stdin,
            responses,
            next_id: 1,
            root: root.to_path_buf(),
            opened: false,
        };
        let root_uri = file_uri(root);
        let _ = client.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": { "name": "barry-harness" },
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": "project" }],
                "capabilities": {
                    "textDocument": {
                        "definition": { "linkSupport": true },
                        "declaration": { "linkSupport": true },
                        "implementation": { "linkSupport": true },
                        "typeDefinition": { "linkSupport": true },
                        "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                        "references": {},
                        "hover": { "contentFormat": ["markdown", "plaintext"] }
                    }
                }
            }),
        )?;
        client.notify("initialized", json!({}))?;
        Ok(client)
    }

    fn definition(
        &mut self,
        method: &str,
        path: &Path,
        line: u64,
        column: u64,
    ) -> Result<String, ToolError> {
        let mut result = self.document_request(method, path, line, column, json!({}))?;
        for _ in 0..20 {
            if !locations(&result).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
            result = self.document_request(method, path, line, column, json!({}))?;
        }
        let found = locations(&result);
        if found.is_empty() {
            return Ok("no matching location was found at this position".to_owned());
        }
        Ok(self.describe_locations(&found))
    }

    fn references(
        &mut self,
        path: &Path,
        line: u64,
        column: u64,
        include_declaration: bool,
    ) -> Result<String, ToolError> {
        let mut result = self.document_request(
            "textDocument/references",
            path,
            line,
            column,
            json!({ "context": { "includeDeclaration": include_declaration } }),
        )?;
        for _ in 0..20 {
            if !locations(&result).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
            result = self.document_request(
                "textDocument/references",
                path,
                line,
                column,
                json!({ "context": { "includeDeclaration": include_declaration } }),
            )?;
        }
        let found = locations(&result);
        if found.is_empty() {
            return Ok("no references were found at this position".to_owned());
        }
        Ok(self.describe_locations(&found))
    }

    fn hover(&mut self, path: &Path, line: u64, column: u64) -> Result<String, ToolError> {
        let mut result =
            self.document_request("textDocument/hover", path, line, column, json!({}))?;
        for _ in 0..20 {
            if !hover_text(&result).trim().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
            result = self.document_request("textDocument/hover", path, line, column, json!({}))?;
        }
        let text = hover_text(&result);
        if text.trim().is_empty() {
            return Ok("no hover information is available at this position".to_owned());
        }
        Ok(text)
    }

    #[allow(clippy::needless_pass_by_value)]
    fn document_request(
        &mut self,
        method: &str,
        path: &Path,
        line: u64,
        column: u64,
        extra: Value,
    ) -> Result<Value, ToolError> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| failed(format!("{} cannot be read: {error}", path.display())))?;
        let uri = file_uri(path);
        if !self.opened {
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": server_language(path),
                        "version": 1,
                        "text": text,
                    }
                }),
            )?;
            self.opened = true;
        }
        let mut params = json!({
            "textDocument": { "uri": uri },
            "position": { "line": line.saturating_sub(1), "character": column.saturating_sub(1) },
        });
        if method == "textDocument/documentSymbol" {
            params = json!({"textDocument":{"uri":uri}});
        }
        if let (Some(target), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        self.request(method, params)
    }

    #[allow(clippy::needless_pass_by_value)]
    fn request(&mut self, method: &str, params: Value) -> Result<Value, ToolError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Err(failed(format!(
                    "the language server did not answer {method} within {} seconds",
                    TIMEOUT.as_secs()
                )));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.responses.recv_timeout(remaining) {
                Ok(value) => {
                    if value.get("method").is_some() {
                        if let Some(server_id) = value.get("id") {
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": server_id,
                                "result": Value::Null,
                            });
                            let _ = self.send(reply);
                        }
                        continue;
                    }
                    if value.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(error) = value.get("error") {
                            return Err(failed(format!(
                                "the language server rejected {method}: {error}"
                            )));
                        }
                        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(failed(format!(
                        "the language server did not answer {method} within {} seconds",
                        TIMEOUT.as_secs()
                    )));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(failed(
                        "the language server stopped before it answered; check that it is installed and the project compiles",
                    ));
                }
            }
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    fn notify(&mut self, method: &str, params: Value) -> Result<(), ToolError> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    #[allow(clippy::needless_pass_by_value)]
    fn send(&mut self, value: Value) -> Result<(), ToolError> {
        let body = serde_json::to_string(&value).map_err(|error| {
            failed(format!(
                "the language server message cannot be encoded: {error}"
            ))
        })?;
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len())
            .and_then(|()| self.stdin.flush())
            .map_err(|error| failed(format!("the language server input closed: {error}")))
    }

    fn describe_locations(&self, found: &[Location]) -> String {
        let mut out = String::new();
        for location in found.iter().take(50) {
            let path = location
                .path
                .strip_prefix(&self.root)
                .unwrap_or(&location.path)
                .to_string_lossy()
                .replace('\\', "/");
            let index = usize::try_from(location.line.saturating_sub(1)).unwrap_or(usize::MAX);
            let text = resolve(&self.root, &location.path.to_string_lossy())
                .ok()
                .filter(|path| crate::ignore_file::refuse(&self.root, path).is_ok())
                .and_then(|path| std::fs::read_to_string(path).ok())
                .and_then(|text| text.lines().nth(index).map(str::to_owned))
                .map_or_else(String::new, |line| {
                    line.trim().chars().take(200).collect::<String>()
                });
            if text.is_empty() {
                let _ = writeln!(out, "{}:{}:{}", path, location.line, location.column);
            } else {
                let _ = writeln!(
                    out,
                    "{}:{}:{}\n    {}",
                    path, location.line, location.column, text
                );
            }
        }
        if found.len() > 50 {
            let _ = writeln!(out, "[{} more locations were cut]", found.len() - 50);
        }
        out
    }

    fn stop(&mut self) {
        let _ = self.send(
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": "shutdown", "params": null }),
        );
        let _ = self.send(json!({ "jsonrpc": "2.0", "method": "exit", "params": null }));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Location {
    path: PathBuf,
    line: u64,
    column: u64,
}

fn locations(value: &Value) -> Vec<Location> {
    let items: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![value],
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| {
            let (uri, range) = if let Some(uri) = item.get("uri").and_then(Value::as_str) {
                (uri, item.get("range")?)
            } else {
                let uri = item.get("targetUri").and_then(Value::as_str)?;
                let range = item
                    .get("targetSelectionRange")
                    .or_else(|| item.get("targetRange"))?;
                (uri, range)
            };
            let start = range.get("start")?;
            Some(Location {
                path: path_from_uri(uri),
                line: start.get("line").and_then(Value::as_u64).unwrap_or(0) + 1,
                column: start.get("character").and_then(Value::as_u64).unwrap_or(0) + 1,
            })
        })
        .collect()
}

fn outline(value: &Value) -> String {
    fn add(items: &Value, depth: usize, lines: &mut Vec<String>) {
        if depth > 24 {
            return;
        }
        for item in items.as_array().into_iter().flatten() {
            if lines.len() >= 500 {
                break;
            }
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            let line = [
                "/selectionRange/start/line",
                "/range/start/line",
                "/location/range/start/line",
            ]
            .iter()
            .find_map(|pointer| item.pointer(pointer)?.as_u64())
            .map_or_else(|| "?".to_owned(), |n| n.saturating_add(1).to_string());
            lines.push(format!(
                "{}{} {line}",
                "  ".repeat(depth),
                name.chars().take(160).collect::<String>()
            ));
            add(&item["children"], depth + 1, lines);
        }
    }
    let mut lines = Vec::new();
    add(value, 0, &mut lines);
    if lines.is_empty() {
        "no symbols reported".to_owned()
    } else {
        crate::truncate::middle(&lines.join("\n"))
    }
}

fn hover_text(value: &Value) -> String {
    let Some(contents) = value.get("contents") else {
        return String::new();
    };
    match contents {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str().map_or_else(
                    || {
                        item.get("value")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    },
                    str::to_owned,
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(_) => contents
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

#[allow(clippy::needless_pass_by_value)]
fn read_loop(mut stdout: ChildStdout, sender: mpsc::Sender<Value>) {
    let mut reader = BufReader::new(&mut stdout);
    while let Some(message) = read_message(&mut reader) {
        if sender.send(message).is_err() {
            break;
        }
    }
}

fn read_message(reader: &mut BufReader<&mut ChildStdout>) -> Option<Value> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("Content-Length:") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length?;
    if length > MAX_MESSAGE_BYTES {
        return None;
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn server_for(path: &Path) -> Option<Server> {
    let extension = path.extension()?.to_string_lossy().to_lowercase();
    match extension.as_str() {
        "rs" => Some(Server {
            program: "rust-analyzer",
            args: &[],
            language: "Rust",
        }),
        "ts" | "tsx" | "js" | "jsx" => Some(Server {
            program: "typescript-language-server",
            args: &["--stdio"],
            language: "TypeScript",
        }),
        "py" => Some(Server {
            program: "pyright-langserver",
            args: &["--stdio"],
            language: "Python",
        }),
        "go" => Some(Server {
            program: "gopls",
            args: &[],
            language: "Go",
        }),
        "c" | "h" | "cpp" | "cc" | "hpp" => Some(Server {
            program: "clangd",
            args: &[],
            language: "C",
        }),
        _ => None,
    }
}

fn server_language(path: &Path) -> &'static str {
    match path.extension().and_then(|value| value.to_str()) {
        Some("rs") => "rust",
        Some("ts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("js") => "javascript",
        Some("jsx") => "javascriptreact",
        Some("py") => "python",
        Some("go") => "go",
        Some("c" | "h") => "c",
        _ => "cpp",
    }
}

fn file_uri(path: &Path) -> String {
    let absolute = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = absolute.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let text = text.strip_prefix('/').unwrap_or(text);
    let mut encoded = String::from("file:///");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

fn path_from_uri(uri: &str) -> PathBuf {
    let text = uri.strip_prefix("file://").unwrap_or(uri);
    let mut decoded: Vec<u8> = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes.next();
            let low = bytes.next();
            if let (Some(high), Some(low)) = (high, low)
                && let Ok(value) =
                    u8::from_str_radix(&format!("{}{}", char::from(high), char::from(low)), 16)
            {
                decoded.push(value);
                continue;
            }
            decoded.push(byte);
            decoded.extend(high);
            decoded.extend(low);
            continue;
        }
        decoded.push(byte);
    }
    let decoded = String::from_utf8_lossy(&decoded).into_owned();
    let windows_drive = decoded.strip_prefix('/').filter(|rest| {
        let bytes = rest.as_bytes();
        bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
    });
    PathBuf::from(windows_drive.unwrap_or(&decoded))
}

fn number(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(crate::lenient_u64)
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolInvalidInput, message)
}

fn failed(message: impl Into<String>) -> ToolError {
    ToolError::new(bh_types::ErrorCode::ToolFailed, message)
}

#[cfg(test)]
mod tests {
    #[test]
    fn outline_handles_nested_and_flat_symbols() {
        let symbols = serde_json::json!([
            {"name":"Type","selectionRange":{"start":{"line":0}},"children":[{"name":"method","range":{"start":{"line":4}}}]},
            {"name":"helper","location":{"range":{"start":{"line":10}}}}
        ]);
        assert_eq!(super::outline(&symbols), "Type 1\n  method 5\nhelper 11");
    }

    #[test]
    fn a_windows_path_becomes_a_file_uri() {
        let uri = super::file_uri(std::path::Path::new(r"C:\work dir\main.rs"));
        assert!(uri.starts_with("file:///C:/work%20dir/main.rs"), "{uri}");
        assert_eq!(
            super::path_from_uri(&uri),
            std::path::PathBuf::from(r"C:\work dir\main.rs")
        );
    }

    #[test]
    fn non_ascii_and_encoded_drive_uris_become_paths() {
        assert_eq!(
            super::path_from_uri("file:///c%3A/Users/o%C4%9Fuz/t%C3%BCrk%C3%A7e.rs"),
            std::path::PathBuf::from("c:/Users/oğuz/türkçe.rs")
        );
        let there_and_back = super::file_uri(std::path::Path::new(r"C:\proje\çğış.rs"));
        assert_eq!(
            super::path_from_uri(&there_and_back),
            std::path::PathBuf::from(r"C:\proje\çğış.rs")
        );
        assert_eq!(
            super::path_from_uri("file:///home/user/a%20b.rs"),
            std::path::PathBuf::from("/home/user/a b.rs")
        );
    }

    #[test]
    #[ignore = "starts a real rust-analyzer"]
    fn rust_analyzer_finds_a_definition() {
        let root = std::env::temp_dir().join(format!("bh-lsp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"lsp-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/main.rs"),
            "fn target() {}\nfn main() { target(); }\n",
        )
        .unwrap();
        let output = super::run(
            "lsp_definition",
            &root,
            &tokio_util::sync::CancellationToken::new(),
            &serde_json::json!({ "path": "src/main.rs", "line": 2, "column": 15 }),
        )
        .unwrap();
        assert!(output.contains("src/main.rs:1"), "{output}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
