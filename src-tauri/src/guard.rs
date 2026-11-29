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

    pub fn reset(&self, session: &str) -> bool {
        match self.lock().remove(session) {
            Some(conversation) => {
                conversation.cancel();
                true
            }
            None => false,
        }
    }

    pub fn seed(&self, session: &str, messages: Vec<Message>) {
        self.lock()
            .insert(session.to_owned(), Conversation::seed(messages));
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
            "turn ended without settling"
        );
        let error = errors::internal(&self.correlation_id);
        self.close(Vec::new(), CloseReason::Failed { error });
    }
}
