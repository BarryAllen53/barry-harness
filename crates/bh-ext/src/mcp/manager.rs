use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bh_types::{McpServerSpec, McpTransport, ToolOrigin, ToolSpec, ipc::ToolPreview};
use serde_json::{Value, json, value::RawValue};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::ExtError;

use super::{
    ask::{Asker, Questions},
    http::Http,
    stdio::Stdio,
    wire,
};

const MAX_NAME: usize = 64;
const RETRY_AFTER: Duration = Duration::from_secs(30);
const PREVIEW_CHARS: usize = 2_000;
const MAX_INSTRUCTIONS_CHARS: usize = 8_000;
pub const TOOL_PREFIX: &str = "mcp__";

pub struct Manager {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    running: HashMap<String, Running>,
    failed: HashMap<String, FailedConnection>,
    aliases: HashMap<String, (String, String)>,
}

impl Inner {
    fn publish(&mut self, server: &str, tools: Vec<wire::ToolDef>) -> Vec<ToolSpec> {
        self.aliases.retain(|_, (owner, _)| owner != server);
        let mut taken: HashSet<String> = self.aliases.keys().cloned().collect();
        let mut specs = Vec::new();
        for tool in tools.into_iter().take(wire::MAX_TOOLS) {
            let exposed = expose(server, &tool.name, &mut taken);
            let schema = RawValue::from_string(tool.schema.to_string())
                .expect("a json schema round trips through serde_json");
            specs.push(ToolSpec {
                name: exposed.clone(),
                description: if tool.description.is_empty() {
                    format!("{} from the {server} server", tool.name)
                } else {
                    tool.description
                },
                input_schema: schema,
                origin: ToolOrigin::Mcp {
                    server: server.to_owned(),
                },
            });
            self.aliases.insert(exposed, (server.to_owned(), tool.name));
        }
        specs
    }
}

struct FailedConnection {
    spec: McpServerSpec,
    cwd: Option<PathBuf>,
    message: String,
    at: Instant,
}

struct Running {
    spec: McpServerSpec,
    cwd: Option<PathBuf>,
    client: Arc<Connection>,
    tools: Vec<ToolSpec>,
    instructions: Option<String>,
}

struct Connection {
    kind: Kind,
    modern: AtomicBool,
}

impl Connection {
    fn is_alive(&self) -> bool {
        match &self.kind {
            Kind::Stdio(stdio) => stdio.is_alive(),
            Kind::Http(_) => true,
        }
    }
}

impl Connection {
    fn events(&self) -> &super::Events {
        match &self.kind {
            Kind::Stdio(stdio) => &stdio.events,
            Kind::Http(http) => &http.events,
        }
    }

    fn questions(&self) -> &Questions {
        match &self.kind {
            Kind::Stdio(stdio) => &stdio.questions,
            Kind::Http(http) => &http.questions,
        }
    }
}

enum Kind {
    Stdio(Box<Stdio>),
    Http(Http),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptInfo {
    pub server: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub arguments: Vec<PromptArgument>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptArgument {
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptMessage {
    pub role: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceInfo {
    pub server: String,
    pub uri: String,
    pub name: String,
    pub title: Option<String>,
    pub mime: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceContent {
    Text { mime: Option<String>, text: String },
    Blob { mime: Option<String>, data: String },
}

#[derive(Clone, Debug)]
pub struct ServerStatus {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub running: bool,
    pub tools: usize,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SyncReport {
    pub started: usize,
    pub stopped: usize,
    pub failed: usize,
}

impl Connection {
    fn stdio(stdio: Stdio) -> Self {
        Self {
            kind: Kind::Stdio(Box::new(stdio)),
            modern: AtomicBool::new(false),
        }
    }

    fn http(http: Http) -> Self {
        Self {
            kind: Kind::Http(http),
            modern: AtomicBool::new(false),
        }
    }

    fn make_modern(&self) {
        self.modern.store(true, Ordering::SeqCst);
    }

    fn modern(&self) -> bool {
        self.modern.load(Ordering::SeqCst)
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ExtError> {
        let params = if self.modern() {
            wire::with_meta(params)
        } else {
            params
        };
        match &self.kind {
            Kind::Stdio(stdio) => stdio.request(method, params, timeout).await,
            Kind::Http(http) => http.request(method, params, timeout, None).await,
        }
    }

    async fn request_cancellable(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Value, ExtError> {
        let params = if self.modern() {
            wire::with_meta(params)
        } else {
            params
        };
        match &self.kind {
            Kind::Stdio(stdio) => {
                stdio
                    .request_cancellable(method, params, timeout, cancel)
                    .await
            }
            Kind::Http(http) => http.request(method, params, timeout, Some(cancel)).await,
        }
    }

    async fn notify(&self, message: Value, timeout: Duration) -> Result<(), ExtError> {
        match &self.kind {
            Kind::Stdio(stdio) => stdio.notify(message).await,
            Kind::Http(http) => http.notify(&message, timeout).await,
        }
    }
}

impl Manager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
        }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn sync(&self, specs: &[McpServerSpec], cwd: Option<&Path>) -> SyncReport {
        let wanted: Vec<McpServerSpec> =
            specs.iter().filter(|spec| spec.enabled).cloned().collect();
        let mut report = SyncReport::default();
        let mut starting: Vec<McpServerSpec> = Vec::new();
        {
            let mut inner = self.inner.lock().await;
            inner.failed.retain(|_, failure| {
                failure.cwd.as_deref() == cwd && wanted.contains(&failure.spec)
            });
            let stale: Vec<String> = inner
                .running
                .iter()
                .filter(|(id, running)| {
                    !wanted.iter().any(|spec| {
                        spec.id == **id && spec == &running.spec && running.cwd.as_deref() == cwd
                    }) || !running.client.is_alive()
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in stale {
                if inner.running.remove(&id).is_some() {
                    report.stopped += 1;
                }
                inner.aliases.retain(|_, (server, _)| server != &id);
                inner.failed.remove(&id);
            }
            for spec in &wanted {
                if inner.running.contains_key(&spec.id) {
                    inner.failed.remove(&spec.id);
                    continue;
                }
                if inner
                    .failed
                    .get(&spec.id)
                    .is_some_and(|failure| failure.at.elapsed() < RETRY_AFTER)
                {
                    continue;
                }
                starting.push(spec.clone());
            }
        }
        self.refresh_changed_tools().await;
        let mut connecting = tokio::task::JoinSet::new();
        for spec in starting {
            let owned_cwd = cwd.map(Path::to_path_buf);
            connecting.spawn(async move {
                let connected = connect(&spec, owned_cwd.as_deref()).await;
                (spec, connected)
            });
        }
        while let Some(joined) = connecting.join_next().await {
            let Ok((spec, connected)) = joined else {
                continue;
            };
            let mut inner = self.inner.lock().await;
            if inner.running.contains_key(&spec.id) {
                continue;
            }
            match connected {
                Ok((connection, tools, instructions)) => {
                    let specs_for_server = inner.publish(&spec.id, tools);
                    inner.running.insert(
                        spec.id.clone(),
                        Running {
                            spec: spec.clone(),
                            cwd: cwd.map(Path::to_path_buf),
                            client: Arc::new(connection),
                            tools: specs_for_server,
                            instructions,
                        },
                    );
                    inner.failed.remove(&spec.id);
                    report.started += 1;
                }
                Err(error) => {
                    tracing::warn!(server = %spec.id, %error, "an mcp server did not start");
                    inner.failed.insert(
                        spec.id.clone(),
                        FailedConnection {
                            message: error.to_string(),
                            at: Instant::now(),
                            spec,
                            cwd: cwd.map(Path::to_owned),
                        },
                    );
                    report.failed += 1;
                }
            }
        }
        report
    }

    async fn refresh_changed_tools(&self) {
        let changed: Vec<(String, Arc<Connection>, Duration)> = {
            let inner = self.inner.lock().await;
            inner
                .running
                .iter()
                .filter(|(_, running)| running.client.events().take_tools_changed())
                .map(|(id, running)| {
                    (
                        id.clone(),
                        Arc::clone(&running.client),
                        Duration::from_millis(running.spec.timeout_ms),
                    )
                })
                .collect()
        };
        let mut listing = tokio::task::JoinSet::new();
        for (id, client, timeout) in changed {
            listing.spawn(async move {
                let tools = list_tools(&client, timeout).await;
                (id, client, tools)
            });
        }
        while let Some(listed) = listing.join_next().await {
            let Ok((id, client, tools)) = listed else {
                continue;
            };
            let mut inner = self.inner.lock().await;
            if !inner
                .running
                .get(&id)
                .is_some_and(|running| Arc::ptr_eq(&running.client, &client))
            {
                continue;
            }
            match tools {
                Ok(tools) => {
                    let specs = inner.publish(&id, tools);
                    if let Some(running) = inner.running.get_mut(&id) {
                        running.tools = specs;
                    }
                }
                Err(error) => {
                    client.events().mark_tools_changed();
                    tracing::warn!(server = %id, %error, "a changed tool list could not be read");
                }
            }
        }
    }

    pub async fn instructions(&self) -> Vec<(String, String)> {
        let inner = self.inner.lock().await;
        let mut found: Vec<(String, String)> = inner
            .running
            .iter()
            .filter_map(|(id, running)| {
                running
                    .instructions
                    .as_ref()
                    .map(|text| (id.clone(), text.clone()))
            })
            .collect();
        found.sort_by(|left, right| left.0.cmp(&right.0));
        found
    }

    pub async fn knows(&self, exposed: &str) -> bool {
        self.inner.lock().await.aliases.contains_key(exposed)
    }

    pub async fn tools(&self) -> Vec<ToolSpec> {
        let inner = self.inner.lock().await;
        let mut tools: Vec<ToolSpec> = inner
            .running
            .values()
            .flat_map(|running| running.tools.iter().cloned())
            .collect();
        tools.sort_by(|left, right| left.name.cmp(&right.name));
        tools
    }

    pub async fn call(
        &self,
        exposed: &str,
        arguments: &Value,
        cancel: &CancellationToken,
        asker: Option<Asker>,
    ) -> Option<Result<wire::RenderedCall, ExtError>> {
        let (client, remote, timeout) = {
            let inner = self.inner.lock().await;
            let (server, remote) = inner.aliases.get(exposed)?.clone();
            let running = inner.running.get(&server)?;
            (
                Arc::clone(&running.client),
                remote,
                Duration::from_millis(running.spec.timeout_ms),
            )
        };
        let params = json!({"name": remote, "arguments": arguments});
        let _listening = asker.map(|asker| client.questions().listen(asker));
        let outcome = client
            .request_cancellable("tools/call", params, timeout, cancel)
            .await;
        Some(match outcome {
            Ok(result) => Ok(wire::render_call(&result)),
            Err(ExtError::Cancelled) => Ok(wire::RenderedCall {
                text: "the operator stopped this call".to_owned(),
                images: Vec::new(),
                is_error: true,
            }),
            Err(error) => Err(error),
        })
    }

    pub async fn preview(&self, exposed: &str, arguments: &str) -> Option<ToolPreview> {
        let inner = self.inner.lock().await;
        let (server, tool) = inner.aliases.get(exposed)?.clone();
        Some(ToolPreview {
            title: format!("Run {tool} on the {server} server"),
            path: None,
            command: None,
            diff: None,
            note: Some(arguments.chars().take(PREVIEW_CHARS).collect()),
            media: None,
            images: Vec::new(),
        })
    }

    pub async fn list_resources(&self, server: Option<&str>) -> Vec<ResourceInfo> {
        let targets: Vec<(String, Arc<Connection>, Duration)> = {
            let inner = self.inner.lock().await;
            inner
                .running
                .iter()
                .filter(|(id, _)| server.is_none_or(|wanted| wanted == *id))
                .map(|(id, running)| {
                    (
                        id.clone(),
                        Arc::clone(&running.client),
                        Duration::from_millis(running.spec.timeout_ms),
                    )
                })
                .collect()
        };
        let mut found = Vec::new();
        for (id, client, timeout) in targets {
            for (method, list, key) in [
                ("resources/list", "resources", "uri"),
                (
                    "resources/templates/list",
                    "resourceTemplates",
                    "uriTemplate",
                ),
            ] {
                for item in pages(&client, method, list, timeout).await {
                    let text = |field: &str| item[field].as_str().map(str::to_owned);
                    let Some(uri) = text(key) else {
                        continue;
                    };
                    found.push(ResourceInfo {
                        server: id.clone(),
                        name: text("name").unwrap_or_else(|| uri.clone()),
                        title: if key == "uriTemplate" {
                            Some("template".to_owned())
                        } else {
                            text("title")
                        },
                        mime: text("mimeType"),
                        uri,
                    });
                }
            }
        }
        found
    }

    pub async fn read_resource(
        &self,
        server: &str,
        uri: &str,
    ) -> Result<Vec<ResourceContent>, ExtError> {
        let (client, timeout) = {
            let inner = self.inner.lock().await;
            let running = inner
                .running
                .get(server)
                .ok_or_else(|| ExtError::Protocol(format!("the {server} server is not running")))?;
            (
                Arc::clone(&running.client),
                Duration::from_millis(running.spec.timeout_ms),
            )
        };
        let result = client
            .request("resources/read", json!({ "uri": uri }), timeout)
            .await?;
        let mut contents = Vec::new();
        for item in result
            .get("contents")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let mime = item
                .get("mimeType")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                contents.push(ResourceContent::Text {
                    mime,
                    text: text.to_owned(),
                });
            } else if let Some(data) = item.get("blob").and_then(Value::as_str) {
                contents.push(ResourceContent::Blob {
                    mime,
                    data: data.to_owned(),
                });
            }
        }
        Ok(contents)
    }

    pub async fn list_prompts(&self, server: Option<&str>) -> Vec<PromptInfo> {
        let targets: Vec<(String, Arc<Connection>, Duration)> = {
            let inner = self.inner.lock().await;
            inner
                .running
                .iter()
                .filter(|(id, _)| server.is_none_or(|wanted| wanted == *id))
                .map(|(id, running)| {
                    (
                        id.clone(),
                        Arc::clone(&running.client),
                        Duration::from_millis(running.spec.timeout_ms),
                    )
                })
                .collect()
        };
        let mut found = Vec::new();
        for (id, client, timeout) in targets {
            for item in pages(&client, "prompts/list", "prompts", timeout).await {
                let text = |field: &str| item[field].as_str().map(str::to_owned);
                let Some(name) = text("name") else {
                    continue;
                };
                let arguments = item["arguments"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .filter_map(|argument| {
                        Some(PromptArgument {
                            name: argument["name"].as_str()?.to_owned(),
                            description: argument["description"].as_str().map(str::to_owned),
                            required: argument["required"].as_bool().unwrap_or(false),
                        })
                    })
                    .collect();
                found.push(PromptInfo {
                    server: id.clone(),
                    name,
                    title: text("title"),
                    description: text("description"),
                    arguments,
                });
            }
        }
        found
    }

    pub async fn get_prompt(
        &self,
        server: &str,
        name: &str,
        arguments: &serde_json::Map<String, Value>,
    ) -> Result<Vec<PromptMessage>, ExtError> {
        let (client, timeout) = {
            let inner = self.inner.lock().await;
            let running = inner
                .running
                .get(server)
                .ok_or_else(|| ExtError::Protocol(format!("the {server} server is not running")))?;
            (
                Arc::clone(&running.client),
                Duration::from_millis(running.spec.timeout_ms),
            )
        };
        let params = if arguments.is_empty() {
            json!({ "name": name })
        } else {
            json!({ "name": name, "arguments": Value::Object(arguments.clone()) })
        };
        let result = client.request("prompts/get", params, timeout).await?;
        let mut messages = Vec::new();
        for item in result
            .get("messages")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user")
                .to_owned();
            let content = item.get("content").unwrap_or(&Value::Null);
            let text = match content.get("type").and_then(Value::as_str) {
                Some("text") => content
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                Some("resource") => content
                    .pointer("/resource/text")
                    .and_then(Value::as_str)
                    .unwrap_or("[embedded resource]")
                    .to_owned(),
                Some("image" | "audio") => format!(
                    "[{} content: {}]",
                    content
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("media"),
                    content
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown type")
                ),
                _ => "[unsupported prompt content]".to_owned(),
            };
            messages.push(PromptMessage { role, text });
        }
        Ok(messages)
    }

    pub async fn recent_events(&self, server: &str, limit: usize) -> Option<Vec<Value>> {
        let client = Arc::clone(&self.inner.lock().await.running.get(server)?.client);
        Some(match &client.kind {
            Kind::Stdio(s) => s.events.recent(limit),
            Kind::Http(h) => h.events.recent(limit),
        })
    }
    pub async fn retry(&self, id: &str) {
        self.inner.lock().await.failed.remove(id);
    }

    pub async fn status(&self, specs: &[McpServerSpec]) -> Vec<ServerStatus> {
        let inner = self.inner.lock().await;
        specs
            .iter()
            .map(|spec| {
                let running = inner
                    .running
                    .get(&spec.id)
                    .filter(|running| running.client.is_alive());
                ServerStatus {
                    id: spec.id.clone(),
                    name: if spec.name.is_empty() {
                        spec.id.clone()
                    } else {
                        spec.name.clone()
                    },
                    transport: match spec.transport {
                        McpTransport::Stdio => "stdio",
                        McpTransport::Http => "http",
                    }
                    .to_owned(),
                    enabled: spec.enabled,
                    running: running.is_some(),
                    tools: running.map_or(0, |running| running.tools.len()),
                    error: running
                        .is_none()
                        .then(|| {
                            inner
                                .failed
                                .get(&spec.id)
                                .map(|failure| failure.message.clone())
                        })
                        .flatten(),
                }
            })
            .collect()
    }
}

impl Default for Manager {
    fn default() -> Self {
        Self::new()
    }
}

async fn connect(
    spec: &McpServerSpec,
    cwd: Option<&Path>,
) -> Result<(Connection, Vec<wire::ToolDef>, Option<String>), ExtError> {
    let connection = match spec.transport {
        McpTransport::Stdio => Connection::stdio(Stdio::spawn(spec, cwd)?),
        McpTransport::Http => {
            let mut spec = spec.clone();
            super::oauth::attach(&mut spec).await?;
            Connection::http(Http::new(&spec)?)
        }
    };
    let timeout = Duration::from_millis(spec.timeout_ms);
    let instructions = match connection
        .request("initialize", wire::initialize_params(), timeout)
        .await
    {
        Ok(result) => {
            connection.notify(wire::initialized(), timeout).await?;
            instructions_of(&result)
        }
        Err(error) if unsupported_version(&error) => {
            tracing::info!(server = %spec.id, "the server speaks the modern mcp protocol");
            connection.make_modern();
            None
        }
        Err(error) => return Err(error),
    };
    let tools = list_tools(&connection, timeout).await?;
    Ok((connection, tools, instructions))
}

fn instructions_of(result: &Value) -> Option<String> {
    let text = result.get("instructions")?.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    Some(cap_instructions(text))
}

fn cap_instructions(text: &str) -> String {
    if text.chars().count() <= MAX_INSTRUCTIONS_CHARS {
        return text.to_owned();
    }
    let mut kept: String = text.chars().take(MAX_INSTRUCTIONS_CHARS).collect();
    kept.push_str("\n[the instructions were longer and were cut]");
    kept
}

fn unsupported_version(error: &ExtError) -> bool {
    match error {
        ExtError::Rpc {
            code,
            message,
            data,
        } => wire::is_unsupported_version(*code, message, data.as_ref()),
        _ => false,
    }
}

async fn pages(client: &Connection, method: &str, list: &str, timeout: Duration) -> Vec<Value> {
    let mut found = Vec::new();
    let mut params = json!({});
    for _ in 0..wire::MAX_PAGES {
        let Ok(mut result) = client.request(method, params, timeout).await else {
            break;
        };
        if let Value::Array(items) = result[list].take() {
            found.extend(items);
        }
        match result["nextCursor"].as_str() {
            Some(cursor) if !cursor.is_empty() => params = json!({"cursor": cursor}),
            _ => break,
        }
    }
    found
}

async fn list_tools(
    connection: &Connection,
    timeout: Duration,
) -> Result<Vec<wire::ToolDef>, ExtError> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..wire::MAX_PAGES {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
        let result = connection.request("tools/list", params, timeout).await?;
        let (mut page, next) = wire::parse_tools(&result);
        tools.append(&mut page);
        if tools.len() >= wire::MAX_TOOLS {
            tools.truncate(wire::MAX_TOOLS);
            return Ok(tools);
        }
        match next {
            Some(value) => cursor = Some(value),
            None => return Ok(tools),
        }
    }
    Ok(tools)
}

fn expose(server: &str, tool: &str, taken: &mut HashSet<String>) -> String {
    let base: String = format!("{TOOL_PREFIX}{server}__{tool}")
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .take(MAX_NAME)
        .collect();
    if taken.insert(base.clone()) {
        return base;
    }
    for suffix in 2..=9_999_u32 {
        let tail = format!("_{suffix}");
        let keep = MAX_NAME.saturating_sub(tail.len());
        let mut candidate: String = base.chars().take(keep).collect();
        candidate.push_str(&tail);
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
    base
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{MAX_NAME, expose};

    #[tokio::test]
    async fn a_changed_server_or_project_bypasses_the_failure_cooldown() {
        let manager = super::Manager::new();
        let mut spec: bh_types::McpServerSpec =
            serde_json::from_str(r#"{"id":"missing","command":"bh-missing-test-program"}"#)
                .unwrap();
        let servers = std::slice::from_ref(&spec);
        assert_eq!(manager.sync(servers, None).await.failed, 1);
        assert_eq!(manager.sync(servers, None).await.failed, 0);
        spec.command.push_str("-updated");
        let servers = std::slice::from_ref(&spec);
        assert_eq!(manager.sync(servers, None).await.failed, 1);
        let root = std::env::temp_dir();
        assert_eq!(manager.sync(servers, Some(&root)).await.failed, 1);
    }

    #[test]
    fn a_name_is_safe_for_a_provider() {
        let name = expose("docs", "read.file", &mut HashSet::new());
        assert_eq!(name, "mcp__docs__read_file");
        assert!(name.len() <= MAX_NAME);
    }

    #[test]
    fn a_long_name_is_cut_to_the_provider_limit() {
        let long = "t".repeat(200);
        let name = expose("server", &long, &mut HashSet::new());
        assert!(name.len() <= MAX_NAME);
    }

    #[test]
    fn a_collision_gets_a_suffix() {
        let mut taken = HashSet::new();
        let first = expose("a", "b.c", &mut taken);
        let second = expose("a", "b_c", &mut taken);
        assert_ne!(first, second);
        assert!(second.ends_with("_2"));
    }
}
