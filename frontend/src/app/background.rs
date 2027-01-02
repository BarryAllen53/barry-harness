use bh_types::ipc::{Attachment, RequestUsage};
use leptos::{prelude::*, task::spawn_local};

use super::{Chat, QueuedMessage};
use crate::{
    components::{
        conversation::{AssistantState, Entry, Stamp, now_ms},
        terminal::Terminal,
    },
    ipc,
    logic::{
        activity::Spoken,
        alerts,
        announcer::Urgency,
        background::Mark,
        pictures::attached,
        transcript::{Ending, FinalMessage},
        usage::Throughput,
    },
};

const RETRY: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Clone)]
pub(super) struct Parked {
    pub(super) turn: u64,
    pub(super) terminal: RwSignal<Terminal>,
    pub(super) plan: Option<bool>,
    pub(super) usage: Option<RequestUsage>,
    pub(super) throughput: Option<Throughput>,
    entries: Vec<Entry>,
    state: RwSignal<AssistantState>,
    running: bool,
    last: Option<(String, Vec<Attachment>)>,
    wakes: u32,
    wake_blocked: bool,
}

impl Chat {
    pub(super) fn parked_turn(self, session: &str) -> Option<(u64, RwSignal<Terminal>)> {
        self.parked.with_value(|map| {
            map.get(session)
                .map(|parked| (parked.turn, parked.terminal))
        })
    }

    pub(super) fn update_parked(self, session: &str, change: impl FnOnce(&mut Parked)) {
        self.parked.update_value(|map| {
            if let Some(parked) = map.get_mut(session) {
                change(parked);
            }
        });
    }

    pub(super) fn mark(self, session: &str, mark: Option<Mark>) {
        if self
            .marks
            .with_untracked(|marks| marks.get(session).copied())
            == mark
        {
            return;
        }
        self.marks.update(|marks| {
            match mark {
                Some(mark) => marks.insert(session.to_owned(), mark),
                None => marks.remove(session),
            };
        });
    }

    pub(super) fn miss(self, session: &str, note: String, prompt: String) {
        let stopped = self
            .parked
            .with_value(|map| map.get(session).is_some_and(|parked| parked.wake_blocked));
        if stopped {
            return;
        }
        self.missed.update_value(|map| {
            map.insert(session.to_owned(), (note, prompt));
        });
    }

    pub(super) fn put_aside(self, session: &str) {
        if let Some((owner, note, prompt)) = self.pending.get_value() {
            self.missed.update_value(|map| {
                map.insert(owner, (note, prompt));
            });
        }
        if !self.queued.with_untracked(Vec::is_empty) {
            self.waiting.update_value(|map| {
                self.queued.update(|items| {
                    map.insert(session.to_owned(), std::mem::take(items));
                });
            });
        }
        if !self.generating.get_untracked() {
            return;
        }
        let entries = self.entries.get_untracked();
        let Some(state) = entries.iter().rev().find_map(|entry| match entry {
            Entry::Assistant { state, .. } => Some(*state),
            Entry::User { .. } | Entry::Notice { .. } => None,
        }) else {
            return;
        };
        let terminal = self.in_app_scope(|| RwSignal::new(Terminal::default()));
        self.terminal.update(|current| terminal.set(current.take()));
        let parked = Parked {
            turn: self.turn.get_value(),
            terminal,
            plan: None,
            usage: self.usage.get_untracked(),
            throughput: self.throughput.get_untracked(),
            entries,
            state,
            running: true,
            last: self.last.get_value(),
            wakes: self.wakes.get_value(),
            wake_blocked: self.wake_blocked.get_value(),
        };
        self.parked.update_value(|map| {
            map.insert(session.to_owned(), parked);
        });
        self.mark(
            session,
            state.try_with_untracked(|state| Mark::live(&state.view)),
        );
    }

    pub(super) fn bring_back(self, session: &str) -> bool {
        self.mark(session, None);
        let missed = self
            .missed
            .try_update_value(|map| map.remove(session))
            .flatten();
        self.pending
            .set_value(missed.map(|(note, prompt)| (session.to_owned(), note, prompt)));
        if let Some(items) = self
            .waiting
            .try_update_value(|map| map.remove(session))
            .flatten()
        {
            self.queued.set(items);
        }
        let Some(parked) = self
            .parked
            .try_update_value(|map| map.remove(session))
            .flatten()
        else {
            return false;
        };
        self.turn.set_value(parked.turn);
        self.terminal.update(|current| {
            parked
                .terminal
                .update(|kept| current.replace_with(kept.take()));
        });
        parked.terminal.dispose();
        let mut spoken = Spoken::default();
        parked.state.with_untracked(|state| {
            let _ = spoken.observe(&state.view);
        });
        self.spoken.set_value(spoken);
        self.entries.set(parked.entries);
        self.last.set_value(parked.last);
        self.wakes.set_value(parked.wakes);
        self.wake_blocked.set_value(parked.wake_blocked);
        self.usage.set(parked.usage);
        self.throughput.set(parked.throughput);
        match parked.plan {
            Some(true) => self.plan_requested.set(true),
            Some(false) => self.plan_approved.set(true),
            None => {}
        }
        self.generating.set(parked.running);
        true
    }

    pub(super) fn finish_parked(self, session: &str, message: Option<&FinalMessage>) {
        let ending = message.map(|message| &message.ending);
        self.mark(session, Mark::ended(ending));
        match ending {
            Some(Ending::Failed(error)) => self.alert(alerts::Kind::Error, &error.message, true),
            Some(Ending::Stopped) | None => {}
            Some(_) => self.alert(
                alerts::Kind::Reply,
                &message.map_or_else(String::new, |message| message.paragraphs.join(" ")),
                true,
            ),
        }
        self.update_parked(session, |parked| {
            parked.running = false;
            parked.terminal.update(Terminal::finish_turn);
        });
        if matches!(ending, Some(Ending::Stopped | Ending::Failed(_))) {
            return;
        }
        if self.next_waiting(session).is_some() {
            self.carry_on(session.to_owned());
        } else {
            self.drop_parked(session);
        }
    }

    pub(super) fn drop_parked(self, session: &str) {
        if let Some(parked) = self
            .parked
            .try_update_value(|map| map.remove(session))
            .flatten()
        {
            parked.terminal.dispose();
        }
    }

    fn next_waiting(self, session: &str) -> Option<QueuedMessage> {
        self.waiting
            .with_value(|map| map.get(session).and_then(|items| items.first().cloned()))
    }

    fn carry_on(self, session: String) {
        spawn_local(async move {
            let busy = self.steering.get_untracked().is_some()
                || !matches!(ipc::turn_running(&session).await, Ok(false));
            let idle = self
                .parked
                .with_value(|map| map.get(&session).is_some_and(|parked| !parked.running));
            if !idle {
                return;
            }
            if busy {
                set_timeout(move || self.carry_on(session), RETRY);
                return;
            }
            let Some(message) = self.next_waiting(&session) else {
                self.drop_parked(&session);
                return;
            };
            self.waiting.update_value(|map| {
                if let Some(items) = map.get_mut(&session) {
                    items.retain(|item| item.id != message.id);
                }
            });
            self.start_parked(session, message);
        });
    }

    fn start_parked(self, session: String, message: QueuedMessage) {
        let state = self.in_app_scope(|| RwSignal::new(AssistantState::started_now()));
        let turn = self.next_turn();
        let user = Entry::User {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            text: message.text.clone(),
            attachments: message.attachments.iter().map(attached).collect(),
            queued: true,
        };
        let assistant = Entry::Assistant {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            state,
        };
        self.update_parked(&session, |parked| {
            parked.entries.extend([user, assistant]);
            parked.turn = turn;
            parked.state = state;
            parked.running = true;
            parked.throughput = None;
            parked.last = Some((message.text.clone(), message.attachments.clone()));
        });
        self.mark(&session, Some(Mark::Working));
        self.launch(session, message.text, message.attachments, state, turn);
    }

    pub(super) fn message_read(
        self,
        session: &str,
        state: RwSignal<AssistantState>,
        turn: u64,
        text: &str,
    ) -> RwSignal<AssistantState> {
        let shown = self.turn.get_value() == turn;
        if !shown && self.parked_turn(session).map(|(parked, _)| parked) != Some(turn) {
            return state;
        }
        let user = Entry::User {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            text: text.to_owned(),
            attachments: Vec::new(),
            queued: true,
        };
        let started = state
            .try_update(|current| {
                current.view.has_steps().then(|| {
                    let next = current.view.hand_over();
                    current.final_message = FinalMessage::assemble(&current.view);
                    current.ended_ms = Some(now_ms());
                    next
                })
            })
            .flatten();
        let next = started.map(|view| {
            self.in_app_scope(|| {
                RwSignal::new(AssistantState {
                    view,
                    ..AssistantState::started_now()
                })
            })
        });
        let place = |entries: &mut Vec<Entry>| {
            if let Some(next) = next {
                entries.push(user);
                entries.push(Entry::Assistant {
                    id: self.allocate_id(),
                    stamp: Stamp::now(),
                    state: next,
                });
            } else {
                entries.insert(entries.len().saturating_sub(1), user);
            }
        };
        let state = next.unwrap_or(state);
        if shown {
            self.entries.update(place);
            let mut spoken = Spoken::default();
            state.with_untracked(|state| {
                let _ = spoken.observe(&state.view);
            });
            self.spoken.set_value(spoken);
            self.announcements
                .say("Barry read your queued message.", Urgency::Lifecycle);
        } else {
            self.update_parked(session, |parked| {
                place(&mut parked.entries);
                parked.state = state;
            });
        }
        state
    }
}
