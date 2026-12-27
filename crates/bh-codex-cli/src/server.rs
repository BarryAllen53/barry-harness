use std::{
    collections::HashMap,
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex as StdMutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc, oneshot},
};

use crate::{CodexError, DISABLED_FEATURES};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

type Pending = Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct PendingRequest<'a> {
    pending: &'a Pending,
    id: u64,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Closed,
}

pub struct AppServer {
    stdin: Mutex<ChildStdin>,
    pending: Pending,
    next: AtomicU64,
    _child: Child,
}

type Outcome = (u64, Result<Value, String>);

pub(crate) fn classify(line: &str) -> Option<Result<Incoming, Outcome>> {
    let object: Value = serde_json::from_str(line).ok()?;
    let method = object.get("method").and_then(Value::as_str);
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    match (method, object.get("id")) {
        (Some(method), Some(id)) => Some(Ok(Incoming::Request {
            id: id.clone(),
            method: method.to_owned(),
            params,
        })),
        (Some(method), None) => Some(Ok(Incoming::Notification {
            method: method.to_owned(),
            params,
        })),
        (None, Some(id)) => {
            let id = id.as_u64()?;
            let outcome = match object.get("error") {
                Some(error) => Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("the request failed")
                    .to_owned()),
                None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Err((id, outcome)))
        }
        (None, None) => None,
    }
}

impl AppServer {
    pub async fn connect(
        program: &Path,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Incoming>), CodexError> {
        let (server, events) = Self::spawn(program)?;
        server
            .request(
                "initialize",
                json!({
                    "clientInfo": { "name": "barry-harness", "title": "Barry Harness", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true }
                }),
                HANDSHAKE_TIMEOUT,
            )
            .await?;
        server.notify("initialized", json!({})).await?;
        Ok((server, events))
    }

    fn spawn(program: &Path) -> Result<(Arc<Self>, mpsc::Receiver<Incoming>), CodexError> {
        let mut command = Command::new(program);
        command.arg("app-server");
        for feature in DISABLED_FEATURES {
            command.arg("-c").arg(format!("features.{feature}=false"));
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        bh_process::quiet(&mut command);
        bh_process::attribute_commits(&mut command);
        let mut child = command.spawn().map_err(CodexError::Spawn)?;
        let stdin = child.stdin.take().ok_or(CodexError::Closed)?;
        let stdout = child.stdout.take().ok_or(CodexError::Closed)?;
        let pending: Pending = Arc::new(StdMutex::new(HashMap::new()));
        let (sender, receiver) = mpsc::channel(512);
        let reader_pending = Arc::clone(&pending);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match classify(&line) {
                    Some(Ok(incoming)) => {
                        if sender.send(incoming).await.is_err() {
                            break;
                        }
                    }
                    Some(Err((id, outcome))) => {
                        let waiter = reader_pending
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&id);
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(outcome);
                        }
                    }
                    None => {}
                }
            }
            reader_pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            let _ = sender.send(Incoming::Closed).await;
        });
        Ok((
            Arc::new(Self {
                stdin: Mutex::new(stdin),
                pending,
                next: AtomicU64::new(1),
                _child: child,
            }),
            receiver,
        ))
    }

    async fn write(&self, message: &Value) -> Result<(), CodexError> {
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .map_err(CodexError::Write)?;
        stdin.flush().await.map_err(CodexError::Write)
    }

    pub async fn request(
        &self,
        method: &str,
        params: Value,
        within: Duration,
    ) -> Result<Value, CodexError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        let _registration = PendingRequest {
            pending: &self.pending,
            id,
        };
        tokio::time::timeout(within, async {
            self.write(&json!({ "id": id, "method": method, "params": params }))
                .await?;
            receiver
                .await
                .map_err(|_| CodexError::Closed)?
                .map_err(CodexError::Rejected)
        })
        .await
        .map_err(|_| CodexError::TimedOut)?
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), CodexError> {
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            self.write(&json!({ "method": method, "params": params })),
        )
        .await
        .map_err(|_| CodexError::TimedOut)?
    }

    pub async fn refuse(&self, id: &Value, message: &str) -> Result<(), CodexError> {
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            self.write(&json!({
                "id": id,
                "error": { "code": -32000, "message": message }
            })),
        )
        .await
        .map_err(|_| CodexError::TimedOut)?
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Incoming, classify};

    #[test]
    fn dropping_a_request_releases_its_waiter() {
        let pending = super::Pending::default();
        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        pending.lock().unwrap().insert(1, sender);
        drop(super::PendingRequest {
            pending: &pending,
            id: 1,
        });
        assert!(pending.lock().unwrap().is_empty());
        assert_eq!(
            receiver.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
    }

    #[test]
    fn a_line_with_a_method_and_an_id_is_a_request_from_the_server() {
        let line = r#"{"id":0,"method":"item/tool/call","params":{"tool":"x"}}"#;
        assert_eq!(
            classify(line).unwrap().unwrap(),
            Incoming::Request {
                id: json!(0),
                method: "item/tool/call".to_owned(),
                params: json!({ "tool": "x" }),
            }
        );
    }

    #[test]
    fn a_line_with_only_a_method_is_a_notification() {
        let line = r#"{"method":"turn/started","params":{"a":1}}"#;
        assert_eq!(
            classify(line).unwrap().unwrap(),
            Incoming::Notification {
                method: "turn/started".to_owned(),
                params: json!({ "a": 1 }),
            }
        );
    }

    #[test]
    fn a_line_with_only_an_id_is_the_answer_to_one_of_our_requests() {
        let ok = classify(r#"{"id":3,"result":{"x":1}}"#)
            .unwrap()
            .unwrap_err();
        assert_eq!(ok, (3, Ok(json!({ "x": 1 }))));
        let failed = classify(r#"{"id":4,"error":{"code":1,"message":"nope"}}"#)
            .unwrap()
            .unwrap_err();
        assert_eq!(failed, (4, Err("nope".to_owned())));
    }

    #[test]
    fn a_line_that_is_not_json_is_ignored() {
        assert!(classify("warning: something").is_none());
        assert!(classify("{}").is_none());
    }
}
