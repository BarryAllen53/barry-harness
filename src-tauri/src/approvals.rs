use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, PoisonError},
};

use bh_types::{
    ErrorCode,
    ipc::{ErrorEnvelope, ToolDecision},
};
use tokio::sync::oneshot;

#[derive(Default)]
pub struct Approvals {
    pending: Mutex<HashMap<(String, String), oneshot::Sender<ToolDecision>>>,
    allowed: Mutex<HashMap<String, HashSet<String>>>,
}

impl Approvals {
    pub fn request(&self, session: &str, call_id: &str) -> oneshot::Receiver<ToolDecision> {
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((session.to_owned(), call_id.to_owned()), sender);
        receiver
    }

    pub fn decide(
        &self,
        session: &str,
        call_id: &str,
        decision: ToolDecision,
    ) -> Result<(), ErrorEnvelope> {
        let sender = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(session.to_owned(), call_id.to_owned()));
        let Some(sender) = sender else {
            return Err(envelope(
                ErrorCode::InvalidRequest,
                "That tool call is no longer waiting for a decision.",
            ));
        };
        sender.send(decision).map_err(|_| {
            envelope(
                ErrorCode::InvalidRequest,
                "That tool call already stopped. Send the message again.",
            )
        })
    }

    pub fn allow(&self, session: &str, name: &str) {
        self.allowed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(session.to_owned())
            .or_default()
            .insert(name.to_owned());
    }

    pub fn is_allowed(&self, session: &str, name: &str) -> bool {
        self.allowed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session)
            .is_some_and(|names| names.contains(name))
    }

    pub fn forget(&self, session: &str) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(known, _), _| known != session);
        self.allowed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
    }
}

fn envelope(code: ErrorCode, message: &str) -> ErrorEnvelope {
    ErrorEnvelope {
        code,
        message: message.to_owned(),
        retryable: false,
        user_action: code.user_action(),
        request_id: None,
        correlation_id: "approval".to_owned(),
    }
}
