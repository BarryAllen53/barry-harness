use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use bh_types::McpServerSpec;
use reqwest::{
    Client, Url,
    header::{ACCEPT, CONTENT_TYPE},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::ExtError;

use super::wire;

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const SESSION_HEADER: &str = "mcp-session-id";

pub struct Http {
    pub(super) events: super::Events,
    client: Client,
    url: Url,
    headers: Vec<(String, String)>,
    session: Mutex<Option<String>>,
    next: AtomicU64,
}

impl Http {
    pub fn new(spec: &McpServerSpec) -> Result<Self, ExtError> {
        let url = Url::parse(&spec.url)
            .map_err(|error| ExtError::Unavailable(format!("the url is not valid: {error}")))?;
        let timeout = Duration::from_millis(spec.timeout_ms);
        let client = bh_provider::http::client_builder(&url, Duration::from_secs(10))
            .timeout(timeout)
            .build()
            .map_err(|error| {
                ExtError::Unavailable(format!("the http client could not be built: {error}"))
            })?;
        let mut headers = Vec::new();
        for header in &spec.headers {
            headers.push((header.name.clone(), crate::expand(&header.value)?));
        }
        Ok(Self {
            events: super::Events::default(),
            client,
            url,
            headers,
            session: Mutex::new(None),
            next: AtomicU64::new(1),
        })
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, ExtError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let message = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        let answers = self.send(&message).await?;
        for message in &answers {
            self.events.capture(message);
        }
        pick(answers, id)
    }

    pub async fn request_cancellable(
        &self,
        method: &str,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, ExtError> {
        tokio::select! {
            result = self.request(method, params) => result,
            () = cancel.cancelled() => Err(ExtError::Cancelled),
        }
    }

    pub async fn notify(&self, message: &Value) -> Result<(), ExtError> {
        self.send(message).await.map(|_| ())
    }

    async fn send(&self, message: &Value) -> Result<Vec<Value>, ExtError> {
        let body = serde_json::to_vec(message).map_err(|error| {
            ExtError::Protocol(format!("the request cannot be encoded: {error}"))
        })?;
        let mut request = self
            .client
            .post(self.url.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(body);
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some(session) = self
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            request = request
                .header(SESSION_HEADER, session)
                .header("mcp-protocol-version", wire::PROTOCOL_VERSION);
        }
        let response = request.send().await.map_err(|error| {
            ExtError::Transport(format!(
                "the server cannot be reached: {}",
                error.without_url()
            ))
        })?;
        if let Some(session) = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|value| value.to_str().ok())
        {
            let mut current = self.session.lock().unwrap_or_else(PoisonError::into_inner);
            *current = Some(session.to_owned());
        }
        let status = response.status();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            ExtError::Transport(format!(
                "the answer could not be read: {}",
                error.without_url()
            ))
        })? {
            if bytes.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(ExtError::Protocol(
                    "the server answered with more than 8 MiB".to_owned(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return if status.is_success() {
                Ok(Vec::new())
            } else {
                Err(ExtError::Transport(format!(
                    "the server answered {}",
                    status.as_u16()
                )))
            };
        }
        let text = String::from_utf8_lossy(&bytes);
        if content_type.contains("text/event-stream") {
            let messages = sse_messages(&text);
            if messages.is_empty() {
                return Err(ExtError::Protocol(
                    "the server sent an event stream without json".to_owned(),
                ));
            }
            return Ok(messages);
        }
        let value: Value = serde_json::from_str(text.trim())
            .map_err(|error| ExtError::Protocol(format!("the answer is not json: {error}")))?;
        Ok(match value {
            Value::Array(items) => items,
            other => vec![other],
        })
    }
}

fn pick(answers: Vec<Value>, id: u64) -> Result<Value, ExtError> {
    for answer in answers {
        if answer.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some((code, message, data)) = wire::error_of(&answer) {
            return Err(ExtError::Rpc {
                code,
                message,
                data,
            });
        }
        return Ok(answer.get("result").cloned().unwrap_or(Value::Null));
    }
    Err(ExtError::Protocol(
        "the server did not answer this request".to_owned(),
    ))
}

fn sse_messages(text: &str) -> Vec<Value> {
    let mut messages = Vec::new();
    let mut data = String::new();
    for line in text.lines().chain(std::iter::once("")) {
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        } else if line.trim().is_empty() {
            if !data.is_empty()
                && let Ok(value) = serde_json::from_str(&data)
            {
                messages.push(value);
            }
            data.clear();
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::sse_messages;

    #[test]
    fn an_event_stream_is_split_into_messages() {
        let text = "event: message\ndata: {\"id\":1}\n\ndata: {\"id\":2,\"result\":{}}\n\n";
        let messages = sse_messages(text);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0], json!({"id": 1}));
        assert_eq!(messages[1]["id"], 2);
    }

    #[test]
    fn a_stream_without_json_is_empty() {
        assert_eq!(sse_messages("data: not json\n\n").len(), 0);
    }
}
