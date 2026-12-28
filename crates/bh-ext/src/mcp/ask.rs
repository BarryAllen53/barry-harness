use std::{
    collections::HashMap,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

pub struct Question {
    pub params: Value,
    pub reply: oneshot::Sender<Value>,
}

pub type Asker = mpsc::UnboundedSender<Question>;

pub(super) struct Questions {
    askers: Mutex<Vec<(u64, Asker)>>,
    next: AtomicU64,
    open: watch::Sender<usize>,
    withdrawn: Mutex<HashMap<String, CancellationToken>>,
}

impl Default for Questions {
    fn default() -> Self {
        Self {
            askers: Mutex::default(),
            next: AtomicU64::new(0),
            open: watch::Sender::new(0),
            withdrawn: Mutex::default(),
        }
    }
}

pub(super) struct Listening<'a> {
    questions: &'a Questions,
    id: u64,
}

impl Drop for Listening<'_> {
    fn drop(&mut self) {
        self.questions
            .askers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(id, _)| *id != self.id);
    }
}

struct Open<'a> {
    questions: &'a Questions,
    id: String,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.questions
            .withdrawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
        self.questions.open.send_modify(|open| *open -= 1);
    }
}

impl Questions {
    pub(super) fn listen(&self, asker: Asker) -> Listening<'_> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.askers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id, asker));
        Listening {
            questions: self,
            id,
        }
    }

    pub(super) fn withdraw(&self, message: &Value) {
        if message["method"] != "notifications/cancelled" {
            return;
        }
        let id = message["params"]["requestId"].to_string();
        if let Some(token) = self
            .withdrawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
        {
            token.cancel();
        }
    }

    pub(super) async fn respond(&self, message: &Value) -> Option<Value> {
        let id = &message["id"];
        let outcome = match message["method"].as_str() {
            Some("ping") => Ok(json!({})),
            Some("elicitation/create") => Ok(self.ask(id, &message["params"]).await?),
            _ => Err(json!({
                "code": -32601,
                "message": "this client answers only pings and questions for the user"
            })),
        };
        Some(match outcome {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        })
    }

    async fn ask(&self, id: &Value, params: &Value) -> Option<Value> {
        let cancelled = json!({"action": "cancel"});
        let asker = self
            .askers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .map(|(_, asker)| asker.clone());
        let Some(asker) = asker else {
            return Some(cancelled);
        };
        let token = CancellationToken::new();
        let id = id.to_string();
        self.withdrawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), token.clone());
        self.open.send_modify(|open| *open += 1);
        let _open = Open {
            questions: self,
            id,
        };
        let (reply, answer) = oneshot::channel();
        let question = Question {
            params: params.clone(),
            reply,
        };
        if asker.send(question).is_err() {
            return Some(cancelled);
        }
        drop(asker);
        tokio::select! {
            () = token.cancelled() => None,
            answer = answer => Some(answer.unwrap_or(cancelled)),
        }
    }

    pub(super) async fn expired(&self, limit: Duration) {
        let mut open = self.open.subscribe();
        let mut left = limit;
        loop {
            if open.wait_for(|open| *open == 0).await.is_err() {
                return;
            }
            let started = Instant::now();
            tokio::select! {
                () = tokio::time::sleep(left) => return,
                _ = open.wait_for(|open| *open > 0) => {
                    left = left.saturating_sub(started.elapsed());
                }
            }
        }
    }
}
