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
    questions: PendingQuestions,
    declined: Mutex<HashMap<(String, String), Vec<usize>>>,
    allowed: Mutex<HashMap<String, HashSet<String>>>,
    rules: Mutex<Vec<String>>,
    custom: Mutex<Vec<String>>,
    hook: Mutex<Option<String>>,
}

type PendingQuestions = Mutex<HashMap<(String, String), oneshot::Sender<Option<Vec<Vec<String>>>>>>;

impl Approvals {
    pub fn configure(&self, settings: &bh_config::Settings) {
        self.set_policy(&settings.tool_rules, &settings.tool_hook);
        self.custom
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&settings.custom_tool_rules);
    }

    pub fn custom_rules(&self) -> Vec<String> {
        self.custom
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn set_policy(&self, rules: &[String], hook: &str) {
        *self.rules.lock().unwrap_or_else(PoisonError::into_inner) = rules.to_vec();
        let hook = hook.trim();
        *self.hook.lock().unwrap_or_else(PoisonError::into_inner) =
            (!hook.is_empty()).then(|| hook.to_owned());
    }

    pub fn rules(&self) -> Vec<String> {
        self.rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn hook(&self) -> Option<String> {
        self.hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn request(&self, session: &str, call_id: &str) -> oneshot::Receiver<ToolDecision> {
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((session.to_owned(), call_id.to_owned()), sender);
        receiver
    }

    pub fn cancel_request(&self, session: &str, call_id: &str) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(session.to_owned(), call_id.to_owned()));
    }

    pub fn decline_parts(&self, session: &str, call_id: &str, parts: Vec<usize>) {
        if parts.is_empty() {
            return;
        }
        self.declined
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((session.to_owned(), call_id.to_owned()), parts);
    }

    pub fn take_declined(&self, session: &str, call_id: &str) -> Vec<usize> {
        self.declined
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(session.to_owned(), call_id.to_owned()))
            .unwrap_or_default()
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

    pub fn ask_question(
        &self,
        session: &str,
        call_id: &str,
    ) -> oneshot::Receiver<Option<Vec<Vec<String>>>> {
        let (sender, receiver) = oneshot::channel();
        self.questions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((session.to_owned(), call_id.to_owned()), sender);
        receiver
    }

    pub fn answer_question(
        &self,
        session: &str,
        call_id: &str,
        answers: Option<Vec<Vec<String>>>,
    ) -> Result<(), ErrorEnvelope> {
        let sender = self
            .questions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(session.to_owned(), call_id.to_owned()));
        let Some(sender) = sender else {
            return Err(envelope(
                ErrorCode::InvalidRequest,
                "That question is no longer waiting for an answer.",
            ));
        };
        sender.send(answers).map_err(|_| {
            envelope(
                ErrorCode::InvalidRequest,
                "That question already stopped. Send the message again.",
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

    pub fn forget_run(&self, session: &str, run: &str) {
        let prefix = format!("{run}:");
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(owner, call), _| owner != session || !call.starts_with(&prefix));
        self.questions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(owner, call), _| owner != session || !call.starts_with(&prefix));
        self.allowed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(run);
    }

    pub fn forget(&self, session: &str) {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(known, _), _| known != session);
        self.declined
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(known, _), _| known != session);
        self.questions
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

#[cfg(test)]
mod tests {
    use super::Approvals;
    use bh_types::ipc::ToolDecision;

    #[tokio::test]
    async fn finishing_a_child_only_forgets_its_pending_cards_and_allowances() {
        let approvals = Approvals::default();
        let parent = approvals.request("session", "call-1");
        let child = approvals.request("session", "child-1:call-1");
        let sibling = approvals.request("session", "child-2:call-1");
        approvals.allow("session", "write_file");
        approvals.allow("child-1", "write_file");
        approvals.allow("child-2", "write_file");
        approvals.forget_run("session", "child-1");
        assert!(child.await.is_err());
        assert!(!approvals.is_allowed("child-1", "write_file"));
        assert!(approvals.is_allowed("session", "write_file"));
        assert!(approvals.is_allowed("child-2", "write_file"));
        approvals
            .decide("session", "call-1", ToolDecision::Allow)
            .unwrap();
        approvals
            .decide("session", "child-2:call-1", ToolDecision::Deny)
            .unwrap();
        assert_eq!(parent.await.unwrap(), ToolDecision::Allow);
        assert_eq!(sibling.await.unwrap(), ToolDecision::Deny);
    }
}
