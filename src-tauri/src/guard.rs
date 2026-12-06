use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use bh_types::{
    Message,
    ipc::{CloseReason, StreamFrame},
};

use crate::{
    agent::AgentRun,
    errors,
    session::{Commit, Conversation},
    turn::FrameSink,
};

#[derive(Clone, Debug, Default)]
pub struct Conversations(Arc<Mutex<HashMap<String, Conversation>>>);

impl Conversations {
    pub fn lock(&self) -> MutexGuard<'_, HashMap<String, Conversation>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn seed(&self, session: &str, messages: Vec<Message>) {
        let mut conversations = self.lock();
        if conversations
            .get(session)
            .is_some_and(Conversation::is_running)
        {
            return;
        }
        conversations.insert(session.to_owned(), Conversation::seed(messages));
    }

    pub fn cancel_running(&self) -> Vec<String> {
        self.lock()
            .iter()
            .filter(|(_, conversation)| conversation.cancel())
            .map(|(session, _)| session.clone())
            .collect()
    }

    pub fn any_running(&self) -> bool {
        self.lock().values().any(Conversation::is_running)
    }

    pub fn is_running(&self, session: &str) -> bool {
        self.lock()
            .get(session)
            .is_some_and(Conversation::is_running)
    }
}

pub struct TurnGuard<S: FrameSink> {
    conversations: Conversations,
    session: String,
    turn: u64,
    correlation_id: String,
    sink: S,
    settled: bool,
}

impl<S: FrameSink> TurnGuard<S> {
    pub fn new(conversations: Conversations, session: String, turn: u64, sink: S) -> Self {
        Self {
            conversations,
            session,
            turn,
            correlation_id: format!("turn-{turn}"),
            sink,
            settled: false,
        }
    }

    pub fn correlation_id(&self) -> &str {
        &self.correlation_id
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn settle(mut self, run: AgentRun) {
        let AgentRun { messages, close } = run;
        self.close(messages, close);
    }

    fn close(&mut self, messages: Vec<Message>, reason: CloseReason) {
        if self.settled {
            return;
        }
        self.settled = true;
        let commit = self
            .conversations
            .lock()
            .get_mut(&self.session)
            .map_or(Commit::Stale, |conversation| {
                conversation.finish(self.turn, messages)
            });
        tracing::info!(
            correlation_id = self.correlation_id,
            ?commit,
            "turn finished"
        );
        if let Err(error) = self.sink.send(StreamFrame::Closed { reason }) {
            tracing::warn!(
                correlation_id = self.correlation_id,
                %error,
                "closing frame was not delivered"
            );
        }
    }
}

impl<S: FrameSink> Drop for TurnGuard<S> {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        tracing::error!(
            correlation_id = self.correlation_id,
            "A turn stopped unexpectedly before it could report a result. A background task panicked or was dropped; look for a panic line just above this one. The user sees a generic internal error."
        );
        let error = errors::internal(&self.correlation_id);
        self.close(Vec::new(), CloseReason::Failed { error });
    }
}

#[cfg(test)]
mod tests {
    use bh_types::{ContentBlock, Message, ModelRef, ProviderKind, Role, TextBlock};

    use super::Conversations;
    use crate::session::Commit;

    fn text(role: Role, text: &str) -> Message {
        Message {
            role,
            blocks: vec![ContentBlock::Text(TextBlock {
                text: text.to_owned(),
            })],
            origin: None,
        }
    }

    fn begin(conversations: &Conversations, session: &str) -> crate::session::TurnTicket {
        conversations
            .lock()
            .entry(session.to_owned())
            .or_default()
            .begin(
                "go".to_owned(),
                ModelRef {
                    provider: ProviderKind::Anthropic,
                    model: "m".to_owned(),
                },
                Vec::new(),
            )
            .unwrap()
    }

    #[test]
    fn cancelling_running_turns_cancels_only_the_running_ones_and_reports_them() {
        let conversations = Conversations::default();
        conversations.seed("idle", Vec::new());
        let running = begin(&conversations, "busy");
        assert!(conversations.any_running());
        assert_eq!(conversations.cancel_running(), ["busy".to_owned()]);
        assert!(running.cancel.is_cancelled());
        assert!(conversations.any_running());
        conversations
            .lock()
            .get_mut("busy")
            .unwrap()
            .finish(running.turn, vec![text(Role::Assistant, "stopped")]);
        assert!(!conversations.any_running());
        assert_eq!(conversations.cancel_running(), Vec::<String>::new());
    }

    #[test]
    fn loading_a_session_does_not_replace_its_running_turn() {
        let conversations = Conversations::default();
        conversations.seed("s-1", vec![text(Role::User, "old")]);
        let ticket = conversations
            .lock()
            .get_mut("s-1")
            .unwrap()
            .begin(
                "next".to_owned(),
                ModelRef {
                    provider: ProviderKind::Anthropic,
                    model: "m".to_owned(),
                },
                Vec::new(),
            )
            .unwrap();
        conversations.seed("s-1", Vec::new());
        let mut locked = conversations.lock();
        let conversation = locked.get_mut("s-1").unwrap();
        assert!(conversation.is_running());
        assert_eq!(
            conversation.finish(ticket.turn, vec![text(Role::Assistant, "done")]),
            Commit::Appended
        );
        drop(locked);
        conversations.seed("s-1", Vec::new());
        assert!(!conversations.lock().get("s-1").unwrap().is_running());
    }
}
