use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use bh_types::McpServerSpec;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{ACCEPT, CONTENT_TYPE},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::ExtError;

use super::{ask::Questions, wire};

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_CHARS: usize = 300;
const NOTICE_TIMEOUT: Duration = Duration::from_secs(5);
const SESSION_HEADER: &str = "mcp-session-id";
const VERSION_HEADER: &str = "mcp-protocol-version";

pub struct Http {
    pub(super) events: super::Events,
    pub(super) questions: Arc<Questions>,
    link: Arc<Link>,
    next: AtomicU64,
}

struct Link {
    client: Client,
    url: Url,
    headers: Vec<(String, String)>,
    handshake: Mutex<Handshake>,
}

#[derive(Clone, Default)]
struct Handshake {
    session: Option<String>,
    version: Option<String>,
}

enum Failure {
    Expired(Option<String>),
    Other(ExtError),
}

impl From<ExtError> for Failure {
    fn from(error: ExtError) -> Self {
        Self::Other(error)
    }
}

impl Link {
    fn handshake(&self) -> std::sync::MutexGuard<'_, Handshake> {
        self.handshake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn post(&self, message: &Value) -> Result<Response, Failure> {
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
        let handshake = self.handshake().clone();
        if let Some(session) = &handshake.session {
            request = request.header(SESSION_HEADER, session);
        }
        if let Some(version) = &handshake.version {
            request = request.header(VERSION_HEADER, version);
        }
        let response = request.send().await.map_err(|error| {
            ExtError::Transport(format!(
                "the server cannot be reached: {}",
                error.without_url()
            ))
        })?;
        if response.status() == StatusCode::NOT_FOUND && handshake.session.is_some() {
            return Err(Failure::Expired(handshake.session));
        }
        if let Some(session) = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|value| value.to_str().ok())
        {
            self.handshake().session = Some(session.to_owned());
        }
        Ok(response)
    }

    async fn notify(&self, message: &Value) -> Result<(), Failure> {
        let response = self.post(message).await?;
        if response.status().is_success() {
            return Ok(());
        }
        Err(refusal(response.status(), &body(response).await?).into())
    }
}

impl Http {
    pub fn new(spec: &McpServerSpec) -> Result<Self, ExtError> {
        let url = Url::parse(&spec.url)
            .map_err(|error| ExtError::Unavailable(format!("the url is not valid: {error}")))?;
        let client = bh_provider::http::client_builder(&url, Duration::from_secs(10))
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
            questions: Arc::default(),
            link: Arc::new(Link {
                client,
                url,
                headers,
                handshake: Mutex::default(),
            }),
            next: AtomicU64::new(1),
        })
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, ExtError> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        let stopped = async {
            match cancel {
                Some(cancel) => cancel.cancelled().await,
                None => std::future::pending().await,
            }
        };
        let outcome = tokio::select! {
            outcome = self.exchange(&message, id) => outcome,
            () = self.questions.expired(timeout) => Err(ExtError::Timeout(format!(
                "{method} took longer than {} seconds",
                timeout.as_secs()
            ))),
            () = stopped => Err(ExtError::Cancelled),
        };
        if matches!(outcome, Err(ExtError::Cancelled | ExtError::Timeout(_)))
            && method != "initialize"
        {
            let link = Arc::clone(&self.link);
            tokio::spawn(async move {
                let notice = wire::cancelled(id);
                let _ = tokio::time::timeout(NOTICE_TIMEOUT, link.notify(&notice)).await;
            });
        }
        outcome
    }

    pub async fn notify(&self, message: &Value, timeout: Duration) -> Result<(), ExtError> {
        match tokio::time::timeout(timeout, self.link.notify(message)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(failure)) => Err(final_error(failure)),
            Err(_) => Err(ExtError::Timeout(
                "the server did not accept a notification in time".to_owned(),
            )),
        }
    }

    async fn exchange(&self, message: &Value, id: u64) -> Result<Value, ExtError> {
        match self.attempt(message, id).await {
            Ok(result) => Ok(result),
            Err(Failure::Expired(session)) => {
                self.renew(session.as_deref()).await?;
                self.attempt(message, id).await.map_err(final_error)
            }
            Err(Failure::Other(error)) => Err(error),
        }
    }

    async fn renew(&self, expired: Option<&str>) -> Result<(), ExtError> {
        {
            let mut handshake = self.link.handshake();
            if handshake.session.as_deref() != expired {
                return Ok(());
            }
            *handshake = Handshake::default();
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let hello = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": wire::initialize_params()
        });
        self.attempt(&hello, id).await.map_err(final_error)?;
        self.link
            .notify(&wire::initialized())
            .await
            .map_err(final_error)?;
        self.events.mark_tools_changed();
        Ok(())
    }

    async fn attempt(&self, message: &Value, id: u64) -> Result<Value, Failure> {
        let response = self.link.post(message).await?;
        let status = response.status();
        let streamed = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|kind| kind.contains("text/event-stream"));
        let result = if status.is_success() && streamed {
            self.follow(response, id).await?
        } else {
            let bytes = body(response).await?;
            if !status.is_success() {
                return Err(refusal(status, &bytes).into());
            }
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|error| ExtError::Protocol(format!("the answer is not json: {error}")))?;
            let messages = match value {
                Value::Array(items) => items,
                other => vec![other],
            };
            messages
                .iter()
                .find_map(|message| self.take(message, id))
                .ok_or_else(unanswered)??
        };
        if message["method"] == "initialize" {
            self.link.handshake().version = result["protocolVersion"].as_str().map(str::to_owned);
        }
        Ok(result)
    }

    async fn follow(&self, mut response: Response, id: u64) -> Result<Value, ExtError> {
        let mut stream = Stream::default();
        while let Some(chunk) = response.chunk().await.map_err(|error| unreadable(&error))? {
            for message in stream.push(&chunk) {
                if let Some(outcome) = self.take(&message, id) {
                    return outcome;
                }
            }
            if stream.held() > MAX_BODY_BYTES {
                return Err(too_large());
            }
        }
        stream
            .push(b"\n\n")
            .iter()
            .find_map(|message| self.take(message, id))
            .unwrap_or_else(|| Err(unanswered()))
    }

    fn take(&self, message: &Value, id: u64) -> Option<Result<Value, ExtError>> {
        if message.get("method").is_some() {
            self.events.capture(message);
            if message.get("id").is_some() {
                let questions = Arc::clone(&self.questions);
                let link = Arc::clone(&self.link);
                let message = message.clone();
                tokio::spawn(async move {
                    let Some(response) = questions.respond(&message).await else {
                        return;
                    };
                    if !matches!(
                        tokio::time::timeout(NOTICE_TIMEOUT, link.notify(&response)).await,
                        Ok(Ok(()))
                    ) {
                        tracing::warn!("an answer could not be sent to an mcp server");
                    }
                });
            } else {
                self.questions.withdraw(message);
            }
            return None;
        }
        if message.get("id").and_then(Value::as_u64) != Some(id) {
            return None;
        }
        Some(match rpc_error(message) {
            Some(error) => Err(error),
            None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        })
    }
}

fn final_error(failure: Failure) -> ExtError {
    match failure {
        Failure::Expired(_) => {
            ExtError::Unavailable("the server ended the session again".to_owned())
        }
        Failure::Other(error) => error,
    }
}

fn unanswered() -> ExtError {
    ExtError::Protocol("the server did not answer this request".to_owned())
}

fn too_large() -> ExtError {
    ExtError::Protocol("the server answered with more than 8 MiB".to_owned())
}

fn unreadable(error: &reqwest::Error) -> ExtError {
    let reason = if error.is_timeout() {
        "it took too long"
    } else {
        "the connection broke"
    };
    ExtError::Transport(format!("the answer could not be read: {reason}"))
}

fn rpc_error(message: &Value) -> Option<ExtError> {
    wire::error_of(message).map(|(code, message, data)| ExtError::Rpc {
        code,
        message,
        data,
    })
}

fn refusal(status: StatusCode, bytes: &[u8]) -> ExtError {
    if let Ok(value) = serde_json::from_slice::<Value>(bytes)
        && value["error"].is_object()
        && let Some(error) = rpc_error(&value)
    {
        return error;
    }
    let text = String::from_utf8_lossy(bytes);
    let text: String = text.trim().chars().take(MAX_ERROR_CHARS).collect();
    let mut message = format!("the server answered {status}");
    if !text.is_empty() && !text.starts_with('<') {
        message.push_str(": ");
        message.push_str(&text);
    }
    ExtError::Transport(message)
}

async fn body(mut response: Response) -> Result<Vec<u8>, ExtError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| unreadable(&error))? {
        if bytes.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[derive(Default)]
struct Stream {
    line: Vec<u8>,
    data: String,
}

impl Stream {
    fn held(&self) -> usize {
        self.line.len() + self.data.len()
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<Value> {
        let mut messages = Vec::new();
        for piece in chunk.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(piece);
            if !piece.ends_with(b"\n") {
                break;
            }
            let line = std::mem::take(&mut self.line);
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(rest) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            } else if line.is_empty() {
                if let Ok(value) = serde_json::from_str(&self.data) {
                    messages.push(value);
                }
                self.data.clear();
            }
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ExtError, StatusCode, Stream, refusal};

    #[test]
    fn an_event_stream_is_split_into_messages() {
        let text = "event: message\ndata: {\"id\":1}\n\ndata: {\"id\":2,\"result\":\"ş\"}\r\n\r\n";
        let whole = Stream::default().push(text.as_bytes());
        assert_eq!(whole, [json!({"id": 1}), json!({"id": 2, "result": "ş"})]);
        let mut stream = Stream::default();
        let pieces: Vec<_> = text
            .as_bytes()
            .chunks(1)
            .flat_map(|byte| stream.push(byte))
            .collect();
        assert_eq!(pieces, whole);
        assert_eq!(stream.held(), 0);
    }

    #[test]
    fn a_stream_without_json_is_empty() {
        assert_eq!(Stream::default().push(b"data: not json\n\n").len(), 0);
    }

    #[test]
    fn a_refused_request_names_the_status_or_the_rpc_error() {
        let plain = refusal(StatusCode::UNAUTHORIZED, br#"{"message":"sign in"}"#).to_string();
        assert!(plain.contains("401"), "{plain}");
        assert!(plain.contains("sign in"), "{plain}");
        let rpc = refusal(
            StatusCode::BAD_REQUEST,
            br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"no"}}"#,
        );
        assert!(matches!(rpc, ExtError::Rpc { code: -32000, .. }), "{rpc}");
    }
}
