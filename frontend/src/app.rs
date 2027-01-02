#![allow(clippy::too_many_lines)]

use std::{cell::Cell, collections::HashMap, rc::Rc};

use bh_types::ipc::Attachment;
use leptos::{ev, html::Textarea, prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;

use crate::{
    components::{
        activity::ActivityOverlay,
        announcer::{Announcements, AnnouncerRegion},
        catalog::Catalog,
        compare::CompareOverlay,
        composer::{Composer, read_text},
        conversation::{
            AssistantState, Conversation as ConversationView, Entry, Stamp, copy_text,
            jump_message, now_ms, now_secs, offset_minutes, transcript,
        },
        icon::{Icon, IconName},
        marketplace::{CatalogScreen, Kind as MarketplaceKind},
        palette::{Command, Palette},
        projects::ProjectsView,
        question::QuestionCardView,
        rewind::RewindPanel,
        session_list::{SessionRail, set_flag},
        settings::{SettingsView, apply_font_scale},
        shortcuts::ShortcutsOverlay,
        status_bar::StatusBar,
        subagents::{SubagentsMenu, collect},
        tasks_panel::TasksPanel,
        terminal::{PowerShellPanel, Terminal},
        theme::ThemePicker,
        todo_panel::TodoPanel,
        toolbar::{ComposerToolbar, ProjectBar, persist},
        update_banner::{UpdateBanner, Updates},
        workspace::WorkspacePanel,
    },
    ipc,
    logic::{
        activity::Spoken,
        alerts,
        announcer::Urgency,
        background::Mark,
        frame_batch::TimedFrame,
        history::{Replayed, replay},
        pictures::attached,
        prefs,
        queue::QueuedMessage,
        reducer::QuestionCard,
        reducer::TurnView,
        session_rows::{arrange, neighbour},
        shortcuts::{Chord, Modifiers, Shortcut},
        speech::Reader,
        subagents::Agent,
        transcript::{Ending, FinalMessage},
        usage::Throughput,
    },
    router::{self, Route, navigate},
};

mod background;
mod branches;
mod workflows;

use background::Parked;

fn slash_action(text: &str) -> Option<&'static str> {
    let name = text.trim().strip_prefix('/')?;
    bh_types::ipc::SLASH_ACTIONS
        .iter()
        .find_map(|&(action, _)| name.eq_ignore_ascii_case(action).then_some(action))
}

const FINISH_CHECK: &str = "Finish check:";

const CONTINUE_PROMPT: &str = "A background task you started has finished. Read its result and carry on with the work you were doing before you started it. If that work is now complete, say what landed in a short summary. Do not wait or poll for the task again.";

fn finished_note(task: &ipc::FinishedTask) -> String {
    let what = task
        .description
        .clone()
        .or_else(|| task.command.clone())
        .unwrap_or_else(|| "a command".to_owned());
    let closing = match task.state {
        ipc::TaskState::Running => "is still running",
        ipc::TaskState::Stopped => "was stopped",
        ipc::TaskState::Exited { code: Some(0) } => "finished",
        ipc::TaskState::Exited { code: Some(_) } => "failed",
        ipc::TaskState::Exited { code: None } => "ended",
    };
    format!("{} {closing}: {what}. Continuing.", task.id)
}

fn focus_message_box() {
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("composer-input"))
        && let Ok(input) = element.dyn_into::<web_sys::HtmlTextAreaElement>()
    {
        let _ = input.focus();
    }
}

const MAX_WAKES: u32 = 25;

#[derive(Clone, Copy)]
struct Chat {
    terminal: RwSignal<Terminal>,
    entries: RwSignal<Vec<Entry>>,
    generating: RwSignal<bool>,
    next_id: StoredValue<u64>,
    next_queue_id: StoredValue<u64>,
    turn: StoredValue<u64>,
    turns: StoredValue<u64>,
    parked: StoredValue<HashMap<String, Parked>>,
    marks: RwSignal<HashMap<String, Mark>>,
    missed: StoredValue<HashMap<String, (String, String)>>,
    waiting: StoredValue<HashMap<String, Vec<QueuedMessage>>>,
    steering: RwSignal<Option<u64>>,
    loading: RwSignal<bool>,
    usage: RwSignal<Option<bh_types::ipc::RequestUsage>>,
    throughput: RwSignal<Option<Throughput>>,
    queued: RwSignal<Vec<QueuedMessage>>,
    compacting: RwSignal<bool>,
    stopping: RwSignal<bool>,
    plan_approved: RwSignal<bool>,
    plan_requested: RwSignal<bool>,
    inbox: RwSignal<Vec<bh_types::ipc::AgentMessage>>,
    restored: RwSignal<Option<QuestionCard>>,
    wakes: StoredValue<u32>,
    wake_blocked: StoredValue<bool>,
    pending: StoredValue<Option<(String, String, String)>>,
    session: StoredValue<Option<String>>,
    project: RwSignal<Option<String>>,
    spoken: StoredValue<Spoken>,
    last: StoredValue<Option<(String, Vec<Attachment>)>>,
    owner: StoredValue<Owner, LocalStorage>,
    notifications: StoredValue<ipc::NotificationsSettings>,
    reader: Reader,
    view: RwSignal<prefs::View>,
    announcements: Announcements,
}

impl Chat {
    fn in_app_scope<T>(self, create: impl FnOnce() -> T) -> T {
        self.owner.with_value(|owner| owner.with(create))
    }

    fn allocate_id(self) -> u64 {
        self.next_id.update_value(|id| *id += 1);
        self.next_id.get_value()
    }

    fn next_turn(self) -> u64 {
        self.turns.update_value(|turn| *turn += 1);
        self.turns.get_value()
    }

    fn queue(self, text: String, attachments: Vec<Attachment>) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        self.next_queue_id.update_value(|id| *id += 1);
        let id = self.next_queue_id.get_value();
        self.queued.update(|list| {
            list.push(QueuedMessage {
                id,
                text,
                attachments,
            });
        });
        true
    }

    fn take_queued(self, id: u64) -> Option<QueuedMessage> {
        let mut taken = None;
        self.queued.update(|list| {
            if let Some(index) = list.iter().position(|message| message.id == id) {
                taken = Some(list.remove(index));
            }
        });
        taken
    }

    fn remove_queued(self, id: u64) {
        self.queued
            .update(|list| list.retain(|message| message.id != id));
    }

    fn send(self, session: Option<String>, text: String, attachments: Vec<Attachment>) -> bool {
        self.submit(session, text, attachments, false)
    }

    fn submit(
        self,
        session: Option<String>,
        text: String,
        attachments: Vec<Attachment>,
        queued: bool,
    ) -> bool {
        if self.generating.get_untracked()
            || self.loading.get_untracked()
            || self.compacting.get_untracked()
            || self.stopping.get_untracked()
        {
            return false;
        }
        let Some(session) = session else {
            return false;
        };
        self.wakes.set_value(0);
        self.wake_blocked.set_value(false);
        self.pending.set_value(None);
        let shown = attachments.iter().map(attached).collect();
        let user = Entry::User {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            text: text.clone(),
            attachments: shown,
            queued,
        };
        self.start_turn(session, text, attachments, user)
    }

    fn wake(self, session: &str, note: String, prompt: String) -> bool {
        if self.session.get_value().as_deref() != Some(session) || self.wake_blocked.get_value() {
            return false;
        }
        if self.generating.get_untracked() || self.compacting.get_untracked() {
            self.pending.update_value(|pending| {
                if let Some((owner, notes, _)) = pending
                    && owner == session
                {
                    notes.push('\n');
                    notes.push_str(&note);
                } else {
                    *pending = Some((session.to_owned(), note, prompt));
                }
            });
            return false;
        }
        if self.loading.get_untracked()
            || self.stopping.get_untracked()
            || self.restored.get_untracked().is_some()
        {
            return false;
        }
        self.resume(session, note, prompt)
    }

    fn alert(self, kind: alerts::Kind, detail: &str, out_of_sight: bool) {
        let settings = self.notifications.get_value();
        let focused = !out_of_sight && leptos::prelude::document().has_focus().unwrap_or(false);
        let wanted = ipc::NotificationsSettings {
            enabled: true,
            ..settings.clone()
        };
        if let Some(sent) = alerts::alert(kind, &wanted, focused, detail) {
            spawn_local(async move {
                let _ = ipc::phone_notify(sent.title, &sent.body).await;
            });
        }
        let Some(shown) = alerts::alert(kind, &settings, focused, detail) else {
            return;
        };
        spawn_local(async move {
            let _ = ipc::notify(shown.title, &shown.body, settings.sound).await;
        });
    }

    fn drain(self) {
        let Some((session, note, prompt)) = self.pending.get_value() else {
            return;
        };
        if self.generating.get_untracked()
            || self.loading.get_untracked()
            || self.compacting.get_untracked()
            || self.stopping.get_untracked()
        {
            return;
        }
        self.pending.set_value(None);
        if self.wake_blocked.get_value() || self.restored.get_untracked().is_some() {
            return;
        }
        self.resume(&session, note, prompt);
    }

    fn resume(self, session: &str, note: String, prompt: String) -> bool {
        if self.session.get_value().as_deref() != Some(session) {
            return false;
        }
        let wakes = self.wakes.get_value();
        if wakes >= MAX_WAKES {
            if wakes == MAX_WAKES {
                self.wakes.set_value(wakes + 1);
                let text = format!(
                    "Automatic continuation stopped after {MAX_WAKES} background wake-ups. Write a message to let the session continue."
                );
                self.announcements.say(text.clone(), Urgency::Lifecycle);
                let notice = Entry::Notice {
                    id: self.allocate_id(),
                    stamp: Stamp::now(),
                    text,
                };
                self.entries.update(|entries| entries.push(notice));
            }
            return false;
        }
        self.wakes.set_value(wakes + 1);
        let notice = Entry::Notice {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            text: note,
        };
        let previous = self.last.get_value();
        let started = self.start_turn(session.to_owned(), prompt, Vec::new(), notice);
        self.last.set_value(previous);
        started
    }

    fn start_turn(
        self,
        session: String,
        text: String,
        attachments: Vec<Attachment>,
        first: Entry,
    ) -> bool {
        self.session.set_value(Some(session.clone()));
        self.restored.set(None);
        self.inbox.set(Vec::new());
        let state = self.in_app_scope(|| RwSignal::new(AssistantState::started_now()));
        let assistant = Entry::Assistant {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            state,
        };
        self.last
            .set_value(Some((text.clone(), attachments.clone())));
        self.entries
            .update(|entries| entries.extend([first, assistant]));
        self.throughput.set(None);
        self.spoken.set_value(Spoken::default());
        let turn = self.next_turn();
        self.turn.set_value(turn);
        self.generating.set(true);
        self.announcements
            .say("Generating response", Urgency::Lifecycle);
        self.launch(session, text, attachments, state, turn);
        true
    }

    fn launch(
        self,
        session: String,
        text: String,
        attachments: Vec<Attachment>,
        state: RwSignal<AssistantState>,
        turn: u64,
    ) {
        spawn_local(async move {
            let owner = session.clone();
            let current = Rc::new(Cell::new(state));
            let shown = Rc::clone(&current);
            let result = ipc::send_prompt(session.clone(), text, attachments, move |frames| {
                let mut rest = frames.as_slice();
                while let Some((at, text)) =
                    rest.iter()
                        .enumerate()
                        .find_map(|(at, (frame, _))| match frame {
                            bh_types::ipc::StreamFrame::MessageRead { text } => Some((at, text)),
                            _ => None,
                        })
                {
                    if at > 0 {
                        self.apply_batch(&owner, shown.get(), &rest[..at], turn);
                    }
                    shown.set(self.message_read(&owner, shown.get(), turn, text));
                    rest = &rest[at + 1..];
                }
                if !rest.is_empty() {
                    self.apply_batch(&owner, shown.get(), rest, turn);
                }
            })
            .await;
            let state = current.get();
            if let Err(error) = result {
                let closed = state
                    .try_update(|current| current.view.fail(error))
                    .unwrap_or(false);
                if closed {
                    self.finish(&session, state, turn);
                }
                if self.turn.get_value() == turn {
                    self.generating.set(false);
                    self.drain();
                }
            }
        });
    }

    fn desktop_request(self, event: &bh_types::ipc::UiEvent, expected: &str) {
        if let bh_types::ipc::UiEvent::DesktopRequest {
            session,
            project,
            request_id,
            operation,
            arguments,
        } = event
            && expected == session.as_str()
        {
            let session = session.clone();
            let request_id = request_id.clone();
            let settings = self.notifications.get_value();
            let operation = operation.clone();
            let arguments = arguments.clone();
            let project = project.clone();
            spawn_local(async move {
                let result = if operation == "notify_user" {
                    let args: serde_json::Value =
                        serde_json::from_str(&arguments).unwrap_or_default();
                    match args["body"]
                        .as_str()
                        .filter(|v| !v.trim().is_empty() && v.len() <= 2000)
                    {
                        Some(body) if settings.enabled => {
                            let _ = ipc::phone_notify("Barry Harness", body).await;
                            ipc::notify("Barry Harness", body, settings.sound)
                                .await
                                .map(|()| "Notification requested.".to_owned())
                                .map_err(|e| e.message)
                        }
                        Some(_) => Err("Notifications are disabled.".into()),
                        None => Err("Invalid notification.".into()),
                    }
                } else {
                    crate::components::automations::operate(
                        project.as_deref(),
                        &operation,
                        &arguments,
                    )
                    .await
                };
                let answer = match result {
                    Ok(text) => vec!["ok".into(), text],
                    Err(error) => vec!["error".into(), error],
                };
                if let Err(error) = ipc::question_answer(&session, &request_id, vec![answer]).await
                {
                    web_sys::console::error_1(&error.message.into());
                }
            });
        }
    }

    fn apply_batch(
        self,
        session: &str,
        state: RwSignal<AssistantState>,
        frames: &[TimedFrame],
        turn: u64,
    ) {
        let shown = self.turn.get_value() == turn;
        let terminal = if shown {
            self.terminal
        } else {
            match self.parked_turn(session) {
                Some((parked, terminal)) if parked == turn => terminal,
                _ => return,
            }
        };
        let applied = state.try_update(|current| {
            let mut closed = false;
            let mut spoken = Vec::new();
            let mut plan_ready = false;
            let mut plan_requested = false;
            let asked_before = current.view.questions().len();
            let approval_before = approval_count(&current.view);
            for (frame, received_ms) in frames {
                Terminal::receive(terminal, frame);
                if let bh_types::ipc::StreamFrame::Batch { events } = frame {
                    for event in events {
                        if let bh_types::ipc::UiEvent::ToolResult {
                            name,
                            ok: true,
                            preview,
                            ..
                        } = event
                            && name == "session_move"
                            && shown
                            && let Some(project) = &preview.path
                        {
                            self.project.set(Some(project.clone()));
                        }
                        self.desktop_request(event, session);
                    }
                    plan_ready |= events.iter().any(|event| {
                        matches!(
                            event,
                            bh_types::ipc::UiEvent::ToolResult { name, ok: true, .. }
                                if name == "plan_ready"
                        )
                    });
                    plan_requested |= events.iter().any(|event| {
                        matches!(
                            event,
                            bh_types::ipc::UiEvent::ToolResult { name, ok: true, .. }
                                if name == "enter_plan_mode"
                        )
                    });
                }
                closed |= current
                    .view
                    .apply_at(frame.clone(), Some(*received_ms))
                    .closed;
                if shown
                    && let Some(words) = self
                        .spoken
                        .try_update_value(|tracker| tracker.observe(&current.view))
                {
                    spoken.extend(words);
                }
            }
            (
                closed,
                current.view.usage(),
                current.view.throughput(),
                spoken,
                plan_ready,
                plan_requested,
                new_question(&current.view, asked_before),
                new_approval(&current.view, approval_before),
                Mark::live(&current.view),
            )
        });
        let Some((
            closed,
            usage,
            throughput,
            spoken,
            plan_ready,
            plan_requested,
            asked,
            approval,
            mark,
        )) = applied
        else {
            return;
        };
        if let Some(asked) = asked {
            self.alert(alerts::Kind::Question, &asked, !shown);
        }
        if let Some(approval) = approval {
            self.alert(alerts::Kind::Approval, &approval, !shown);
        }
        if !shown {
            self.update_parked(session, |parked| {
                if usage.is_some() {
                    parked.usage = usage;
                }
                parked.throughput = throughput;
                if plan_requested {
                    parked.plan = Some(true);
                } else if plan_ready {
                    parked.plan = Some(false);
                }
            });
            self.mark(session, Some(mark));
            if closed {
                self.finish(session, state, turn);
            }
            return;
        }
        if plan_ready {
            self.plan_approved.set(true);
        }
        if plan_requested {
            self.plan_requested.set(true);
        }
        if usage.is_some() {
            self.usage.set(usage);
        }
        self.throughput.set(throughput);
        if !spoken.is_empty() {
            self.announcements
                .say(spoken.join(". "), Urgency::Lifecycle);
        }
        if closed {
            self.finish(session, state, turn);
        }
    }

    fn finish(self, session: &str, state: RwSignal<AssistantState>, turn: u64) {
        let message = state
            .try_update(|current| {
                current.final_message = FinalMessage::assemble(&current.view);
                current.ended_ms = Some(now_ms());
                current.final_message.clone()
            })
            .flatten();
        let shown = self.turn.get_value() == turn;
        if !shown && self.parked_turn(session).map(|(parked, _)| parked) != Some(turn) {
            return;
        }
        let (usage, throughput) =
            state.with_untracked(|current| (current.view.usage(), current.view.throughput()));
        let stored = throughput.map(|throughput| ipc::StoredThroughput {
            tokens: throughput.tokens,
            elapsed_ms: throughput.elapsed_ms,
        });
        let owner = session.to_owned();
        spawn_local(async move {
            let _ = ipc::session_meter_set(&owner, usage, stored).await;
        });
        if !shown {
            self.finish_parked(session, message.as_ref());
            return;
        }
        self.terminal.update(Terminal::finish_turn);
        self.generating.set(false);
        self.drain();
        if let Some(message) = message {
            let text = message.announcement();
            match &message.ending {
                Ending::Failed(error) => self.alert(alerts::Kind::Error, &error.message, false),
                Ending::Stopped => {}
                _ => {
                    self.alert(alerts::Kind::Reply, &message.paragraphs.join(" "), false);
                    self.read_reply(state);
                }
            }
            let announcements = self.announcements;
            request_animation_frame(move || announcements.say(text, Urgency::Terminal));
        }
    }

    fn read_reply(self, state: RwSignal<AssistantState>) {
        if !self.view.with_untracked(|view| view.read_replies) {
            return;
        }
        let id = self.entries.with_untracked(|entries| {
            entries.iter().rev().find_map(|entry| match entry {
                Entry::Assistant {
                    id, state: shown, ..
                } if *shown == state => Some(*id),
                _ => None,
            })
        });
        if let Some(id) = id {
            let (_, answer) = state.with_untracked(AssistantState::work_and_answer);
            self.reader.read(id, &answer);
        }
    }

    fn leave(self) {
        self.reader.stop();
        self.loading.set(true);
        self.turn.set_value(self.next_turn());
        self.last.set_value(None);
        self.entries.set(Vec::new());
        self.terminal.update(Terminal::reset);
        self.generating.set(false);
        self.usage.set(None);
        self.throughput.set(None);
        self.queued.set(Vec::new());
        self.spoken.set_value(Spoken::default());
        self.inbox.set(Vec::new());
        self.restored.set(None);
        self.session.set_value(None);
        self.pending.set_value(None);
        self.wake_blocked.set_value(false);
        self.wakes.set_value(0);
    }

    fn stop(self, session: String) {
        if !self.generating.get_untracked() || self.stopping.get_untracked() {
            return;
        }
        self.stopping.set(true);
        self.wake_blocked.set_value(true);
        self.pending.set_value(None);
        let announcements = self.announcements;
        spawn_local(async move {
            if let Err(error) = ipc::cancel_turn(session).await {
                announcements.say(format!("Error: {}", error.message), Urgency::Terminal);
            }
            self.stopping.set(false);
        });
    }
}

fn new_question(view: &TurnView, asked_before: usize) -> Option<String> {
    let cards = view.questions();
    if cards.len() <= asked_before {
        return None;
    }
    cards
        .last()
        .and_then(|card| card.questions.first())
        .map(|prompt| prompt.question.clone())
}

fn approval_count(view: &TurnView) -> usize {
    view.approvals().len()
}

fn new_approval(view: &TurnView, before: usize) -> Option<String> {
    let cards = view.approvals();
    if cards.len() <= before {
        return None;
    }
    let card = cards.last()?;
    let title = card.preview.title.trim();
    Some(if title.is_empty() {
        format!("{} needs your approval.", card.name)
    } else {
        title.to_owned()
    })
}

fn restored_answer_text(card: &QuestionCard, answers: &[Vec<String>]) -> String {
    let parts = card
        .questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let answer = answers
                .get(index)
                .filter(|answer| !answer.is_empty())
                .map_or_else(|| "Unanswered".to_owned(), |answer| answer.join(", "));
            format!("{:?}={:?}", question.question, answer)
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "User has answered your questions: {parts}. You can now continue with the user's answers in mind."
    )
}

fn millis(secs: i64) -> u64 {
    u64::try_from(secs).unwrap_or(0) * 1_000
}

#[allow(clippy::large_types_passed_by_value)]
fn hydrate(chat: Chat, messages: &[ipc::StoredMessage]) {
    let entries = replay(messages)
        .into_iter()
        .map(|item| match item {
            Replayed::User {
                text,
                attachments,
                at,
            } => {
                if attachments.is_empty() && text.trim() == CONTINUE_PROMPT {
                    return Entry::Notice {
                        id: chat.allocate_id(),
                        stamp: Stamp::at(at),
                        text: "Resumed after a background task finished.".to_owned(),
                    };
                }
                if attachments.is_empty() && text.starts_with(FINISH_CHECK) {
                    return Entry::Notice {
                        id: chat.allocate_id(),
                        stamp: Stamp::at(at),
                        text: "Barry checked the work and the agent carried on in the same turn."
                            .to_owned(),
                    };
                }
                Entry::User {
                    id: chat.allocate_id(),
                    stamp: Stamp::at(at),
                    text,
                    attachments,
                    queued: false,
                }
            }
            Replayed::Assistant {
                view,
                started,
                ended,
            } => {
                let at = started.or(ended);
                let final_message = FinalMessage::assemble(&view);
                Entry::Assistant {
                    id: chat.allocate_id(),
                    stamp: Stamp::at(at),
                    state: chat.in_app_scope(|| {
                        RwSignal::new(AssistantState {
                            view: *view,
                            final_message,
                            started_ms: started.map(millis),
                            ended_ms: ended.map(millis),
                            reveal: false,
                        })
                    }),
                }
            }
        })
        .collect();
    chat.entries.set(entries);
}

pub(crate) fn compact_viewport() -> bool {
    window()
        .match_media("(max-width: 1180px), (max-height: 560px)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches())
}

#[component]
pub fn App() -> impl IntoView {
    let route = RwSignal::new(router::parse(&router::current_path()));
    router::listen(route);
    let view_prefs = prefs::load_view();
    Effect::new(move |_| {
        let width = view_prefs.with(|view| view.width.value());
        if let Some(Err(error)) = document()
            .document_element()
            .map(|root| root.set_attribute("data-width", width))
        {
            report_warn!("the conversation width could not be changed: {error:?}");
        }
    });
    let compacting = RwSignal::new(false);
    let session_project = RwSignal::new(None::<String>);
    let chat = Chat {
        project: session_project,
        terminal: RwSignal::new(Terminal::default()),
        entries: RwSignal::new(Vec::new()),
        generating: RwSignal::new(false),
        next_id: StoredValue::new(0),
        next_queue_id: StoredValue::new(0),
        turn: StoredValue::new(0),
        turns: StoredValue::new(0),
        parked: StoredValue::new(HashMap::new()),
        marks: RwSignal::new(HashMap::new()),
        missed: StoredValue::new(HashMap::new()),
        waiting: StoredValue::new(HashMap::new()),
        steering: RwSignal::new(None),
        loading: RwSignal::new(false),
        usage: RwSignal::new(None),
        throughput: RwSignal::new(None),
        queued: RwSignal::new(Vec::new()),
        compacting,
        stopping: RwSignal::new(false),
        plan_approved: RwSignal::new(false),
        plan_requested: RwSignal::new(false),
        inbox: RwSignal::new(Vec::new()),
        restored: RwSignal::new(None),
        wakes: StoredValue::new(0),
        wake_blocked: StoredValue::new(false),
        pending: StoredValue::new(None),
        session: StoredValue::new(None),
        spoken: StoredValue::new(Spoken::default()),
        last: StoredValue::new(None),
        owner: StoredValue::new_local(Owner::current().expect("the app runs inside an owner")),
        notifications: StoredValue::new(ipc::NotificationsSettings::default()),
        reader: Reader::new(),
        view: view_prefs,
        announcements: Announcements::default(),
    };
    let busy = Memo::new(move |_| {
        chat.generating.get()
            || chat
                .marks
                .with(|marks| marks.values().any(|mark| mark.running()))
    });
    let updates = Updates::new(busy.into(), chat.announcements);
    updates.follow();
    let settings = RwSignal::new(None::<ipc::Settings>);
    let settings_error = RwSignal::new(None::<String>);
    let close_requested = RwSignal::new(false);
    StoredValue::new_local(ipc::listen_close_requested(move || {
        if matches!(route.get_untracked(), Route::Settings) {
            close_requested.set(true);
        } else {
            spawn_local(async move {
                if let Err(error) = ipc::finish_close().await {
                    settings_error.set(Some(error.message));
                }
            });
        }
    }));
    let statuses = RwSignal::new(Vec::<ipc::SignInStatus>::new());
    let catalog = Catalog::new();
    let projects = RwSignal::new(Vec::<ipc::ProjectEntry>::new());
    let sessions = RwSignal::new(Vec::<ipc::SessionSummary>::new());
    let session_error = RwSignal::new(None::<String>);
    let active = RwSignal::new(None::<String>);

    let missing = RwSignal::new(None::<String>);
    let todos = RwSignal::new(Vec::<ipc::TodoItem>::new());
    let tasks = RwSignal::new(Vec::<ipc::TaskView>::new());
    let draft = RwSignal::new(String::new());
    let commands = RwSignal::new(Vec::<ipc::SlashCommand>::new());
    let rewind_open = RwSignal::new(false);
    let reload = RwSignal::new(0_u64);
    let seen_reload = StoredValue::new(0_u64);
    let files = RwSignal::new(Vec::<bh_types::ipc::Attachment>::new());
    let drafts = StoredValue::new(if ipc::remote_mode() {
        std::collections::HashMap::new()
    } else {
        prefs::load_drafts()
    });
    let retry = Callback::new(move |()| {
        if let Some((text, files)) = chat.last.get_value() {
            let _ = chat.send(active.get_untracked(), text, files);
        }
    });
    let steering = chat.steering;
    let queue_nudge = RwSignal::new(0_u64);
    let checking = StoredValue::new(false);
    let steer_paused = RwSignal::new(false);
    let recalled = StoredValue::new(None::<(u64, bool)>);
    let release = move |id: u64, edit: bool| {
        if let Some(message) = chat.take_queued(id)
            && edit
        {
            draft.set(message.text);
            files.set(message.attachments);
        }
    };
    let withdraw = move |id: u64, edit: bool| {
        if steering.get_untracked() != Some(id) {
            release(id, edit);
            return;
        }
        let Some(session) = active.get_untracked() else {
            return;
        };
        recalled.set_value(Some((id, edit)));
        spawn_local(async move {
            let _ = ipc::steer_cancel(&session).await;
        });
    };
    Effect::new(move |_| {
        if !chat.generating.get()
            || chat.loading.get()
            || chat.compacting.get()
            || chat.stopping.get()
            || steering.get().is_some()
            || steer_paused.get()
        {
            return;
        }
        let Some(session) = active.get() else { return };
        let Some(message) = chat.queued.with(|list| {
            list.first()
                .filter(|message| !message.waits_for_next_turn())
                .cloned()
        }) else {
            return;
        };
        let id = message.id;
        steering.set(Some(id));
        spawn_local(async move {
            let received = ipc::steer_prompt(&session, &message.text).await.is_ok();
            let recall = recalled
                .try_update_value(Option::take)
                .flatten()
                .filter(|(recalled, _)| *recalled == id);
            let current = active.get_untracked().as_ref() == Some(&session);
            if received && current {
                chat.remove_queued(id);
            } else if received {
                chat.waiting.update_value(|map| {
                    if let Some(items) = map.get_mut(&session) {
                        items.retain(|item| item.id != id);
                    }
                });
            } else if let Some((id, edit)) = recall.filter(|_| current) {
                release(id, edit);
            } else {
                steer_paused.set(true);
                leptos::prelude::set_timeout(
                    move || steer_paused.set(false),
                    std::time::Duration::from_millis(400),
                );
            }
            steering.set(None);
        });
    });
    Effect::new(move |_| {
        let _ = queue_nudge.get();
        if chat.generating.get()
            || chat.loading.get()
            || chat.compacting.get()
            || chat.stopping.get()
            || steering.get().is_some()
            || checking.get_value()
        {
            return;
        }
        let Some(session) = active.get() else { return };
        let Some(id) = chat.queued.with(|list| list.first().map(|item| item.id)) else {
            return;
        };
        checking.set_value(true);
        spawn_local(async move {
            let ready = matches!(ipc::turn_running(&session).await, Ok(false));
            checking.set_value(false);
            if ready
                && active.get_untracked().as_ref() == Some(&session)
                && chat.session.get_value().as_ref() == Some(&session)
                && steering.get_untracked().is_none()
                && let Some(message) = chat
                    .queued
                    .with_untracked(|list| list.first().filter(|item| item.id == id).cloned())
                && chat.submit(Some(session), message.text, message.attachments, true)
            {
                chat.remove_queued(id);
                return;
            }
            leptos::prelude::set_timeout(
                move || queue_nudge.update(|tick| *tick += 1),
                std::time::Duration::from_millis(if ready { 50 } else { 500 }),
            );
        });
    });
    let draft_key = StoredValue::new(String::new());
    let files_by_session = StoredValue::new(std::collections::HashMap::<
        String,
        Vec<bh_types::ipc::Attachment>,
    >::new());
    Effect::new(move |_| {
        let next = active.get().unwrap_or_default();
        let previous = draft_key.get_value();
        if previous == next {
            return;
        }
        drafts.update_value(|map| {
            map.insert(previous.clone(), draft.get_untracked());
        });
        files_by_session.update_value(|map| {
            map.insert(previous, files.get_untracked());
        });
        let restored = drafts
            .with_value(|map| map.get(&next).cloned())
            .unwrap_or_default();
        let restored_files = files_by_session
            .with_value(|map| map.get(&next).cloned())
            .unwrap_or_default();
        draft_key.set_value(next);
        draft.set(restored);
        files.set(restored_files);
    });
    let draft_save = StoredValue::new(0_u64);
    Effect::new(move |_| {
        draft.track();
        if ipc::remote_mode() {
            return;
        }
        draft_save.update_value(|save| *save += 1);
        let save = draft_save.get_value();
        leptos::prelude::set_timeout(
            move || {
                if draft_save.try_get_value() == Some(save) {
                    drafts.update_value(|map| {
                        map.insert(draft_key.get_value(), draft.get_untracked());
                        prefs::save_drafts(map);
                    });
                }
            },
            std::time::Duration::from_millis(500),
        );
    });
    let slash_typed = Memo::new(move |_| {
        draft.with(|text| text.starts_with('/') && !text.contains(char::is_whitespace))
    });
    let command_request = StoredValue::new(0u64);
    Effect::new(move |_| {
        let id = active.get();
        session_project.track();
        let token = command_request.get_value().wrapping_add(1);
        command_request.set_value(token);
        if !slash_typed.get() {
            return;
        }
        commands.set(ipc::builtin_commands());
        let Some(session) = id else {
            return;
        };
        spawn_local(async move {
            if let Ok(list) = ipc::slash_list(&session).await
                && command_request.try_get_value() == Some(token)
            {
                commands.set(list);
            }
        });
    });
    let compact_layout = RwSignal::new(compact_viewport());
    let rail = RwSignal::new(!compact_layout.get_untracked());
    let workspace_open = RwSignal::new(!compact_layout.get_untracked());
    let mobile_menu = RwSignal::new(false);
    let controls = RwSignal::new(false);
    let close_mobile = move || {
        if compact_layout.get_untracked() {
            rail.set(false);
            workspace_open.set(false);
            mobile_menu.set(false);
            controls.set(false);
        }
    };
    let resize = window_event_listener(ev::resize, move |_| {
        let next = compact_viewport();
        if next != compact_layout.get_untracked() {
            compact_layout.set(next);
            rail.set(!next);
            workspace_open.set(!next);
            mobile_menu.set(false);
            controls.set(false);
        }
    });
    on_cleanup(move || resize.remove());
    Effect::new(move |_| {
        route.track();
        close_mobile();
    });
    let subagents_open = RwSignal::new(false);
    let subagents = Memo::new(move |previous: Option<&Vec<Agent>>| {
        if !route.with(Route::shows_chat) {
            return previous.cloned().unwrap_or_default();
        }
        chat.entries.with(|entries| collect(entries))
    });
    let load_settings = move || {
        spawn_local(async move {
            match ipc::settings_get().await {
                Ok(loaded) => {
                    apply_font_scale(loaded.font_scale);
                    projects.set(loaded.projects.clone());
                    settings.set(Some(loaded));
                }
                Err(error) => settings_error.set(Some(error.message)),
            }
        });
    };
    load_settings();
    StoredValue::new_local(ipc::listen_settings_changed(load_settings));
    Effect::new(move |_| {
        if let Some(current) = settings.get() {
            chat.notifications.set_value(current.notifications);
            chat.terminal
                .update(|state| state.set_manual_only(current.keep_powershell_collapsed));
        }
    });
    catalog.reload();
    catalog.follow_changes();
    Effect::new(move |_| {
        if !chat.plan_requested.get() {
            return;
        }
        chat.plan_requested.set(false);
        let Some(current) = settings.get_untracked() else {
            return;
        };
        if current.plan_mode {
            return;
        }
        let mut next = current;
        next.plan_mode = true;
        settings.set(Some(next.clone()));
        chat.announcements.say(
            "Plan mode is on. Barry reads and plans first.",
            Urgency::Terminal,
        );
        spawn_local(async move {
            let _ = ipc::settings_set(&next, None).await;
        });
    });
    Effect::new(move |_| {
        if !chat.plan_approved.get() {
            return;
        }
        chat.plan_approved.set(false);
        let Some(current) = settings.get_untracked() else {
            return;
        };
        if !current.plan_mode {
            return;
        }
        let mut next = current;
        next.plan_mode = false;
        settings.set(Some(next.clone()));
        chat.announcements
            .say("Plan approved. Plan mode is off.", Urgency::Terminal);
        spawn_local(async move {
            let _ = ipc::settings_set(&next, None).await;
        });
    });
    let session_list_generation = RwSignal::new(0_u64);
    let refresh_sessions = move || {
        let generation = session_list_generation.get_untracked() + 1;
        session_list_generation.set(generation);
        spawn_local(async move {
            match ipc::session_list().await {
                Ok(list) => {
                    if session_list_generation.get_untracked() == generation {
                        sessions.set(list);
                        session_error.set(None);
                    }
                }
                Err(error) => {
                    if session_list_generation.get_untracked() == generation {
                        session_error.set(Some(error.message.clone()));
                        report_warn!("sessions could not be listed: {}", error.message);
                    }
                }
            }
        });
    };
    refresh_sessions();
    let workflow = workflows::Panel::new(
        &chat,
        active,
        draft,
        settings,
        Callback::new(move |()| refresh_sessions()),
    );
    StoredValue::new_local(ipc::listen_sessions_changed(refresh_sessions));
    let session_tick = set_interval_with_handle(
        move || {
            workflow.poll();
            if busy.get_untracked() {
                refresh_sessions();
            }
        },
        std::time::Duration::from_secs(3),
    )
    .ok();
    on_cleanup(move || {
        if let Some(tick) = session_tick {
            tick.clear();
        }
    });
    StoredValue::new_local(ipc::listen_agent_message(move |message| {
        if message.kind == "task" {
            return;
        }
        let current = active.get_untracked();
        let belongs_here = current.as_ref().is_some_and(|session| {
            message.to == format!("session:{session}")
                || (message.to.starts_with("run:") && message.from_session == *session)
        });
        if !belongs_here {
            return;
        }
        chat.inbox.update(|list| {
            if !list.iter().any(|known| known.id == message.id) {
                list.push(message);
                if list.len() > 64 {
                    list.remove(0);
                }
            }
        });
    }));
    StoredValue::new_local(ipc::listen_terminal(move |(session, event)| {
        if active.get_untracked().as_deref() == Some(&session) {
            chat.terminal
                .update(|terminal| terminal.apply(&event, true));
        } else if let Some((_, terminal)) = chat.parked_turn(&session) {
            terminal.update(|terminal| terminal.apply(&event, true));
        }
    }));
    let task_loads = StoredValue::new(0_u64);
    let refresh_tasks = move |session: String| {
        if active.get_untracked().as_deref() != Some(session.as_str()) {
            return;
        }
        task_loads.update_value(|load| *load += 1);
        let load = task_loads.get_value();
        spawn_local(async move {
            if let Ok(list) = ipc::tasks_list(&session).await
                && task_loads.try_get_value() == Some(load)
                && active.get_untracked().as_deref() == Some(session.as_str())
            {
                tasks.set(list);
            }
        });
    };
    StoredValue::new_local(ipc::listen_tasks_changed(refresh_tasks));
    if ipc::remote_mode() {
        StoredValue::new_local(ipc::listen_remote_resync(move || {
            if let Some(session) = active.get_untracked() {
                refresh_tasks(session);
            }
        }));
    }
    StoredValue::new_local(ipc::listen_task_finished(move |task: ipc::FinishedTask| {
        if active.get_untracked().as_deref() != Some(task.session.as_str()) {
            chat.miss(
                &task.session,
                finished_note(&task),
                CONTINUE_PROMPT.to_owned(),
            );
            return;
        }
        chat.wake(
            &task.session,
            finished_note(&task),
            CONTINUE_PROMPT.to_owned(),
        );
    }));
    let loads = StoredValue::new(0_u64);
    let list_loads = StoredValue::new(0_u64);
    Effect::new(move |_| {
        let session = active.get();
        if !chat.generating.get() {
            list_loads.update_value(|load| *load += 1);
            let load = list_loads.get_value();
            if let Some(session) = session {
                refresh_tasks(session.clone());
                spawn_local(async move {
                    if let Ok(list) = ipc::todos_list(&session).await
                        && list_loads.try_get_value() == Some(load)
                        && active.get_untracked().as_deref() == Some(session.as_str())
                    {
                        todos.set(list);
                    }
                });
            }
        }
    });
    Effect::new(move || {
        let tick = reload.get();
        let forced = tick != seen_reload.get_value();
        seen_reload.set_value(tick);
        match route.get() {
            Route::Root => {
                spawn_local(async move {
                    let open = match ipc::session_list().await {
                        Ok(list) if list.iter().any(|entry| !entry.archived) => list
                            .into_iter()
                            .find(|entry| !entry.archived)
                            .map(|entry| entry.id),
                        Ok(_) => match ipc::session_new(None).await {
                            Ok(view) => Some(view.id),
                            Err(error) => {
                                report_warn!("session could not be created: {}", error.message);
                                session_error.set(Some(error.message));
                                None
                            }
                        },
                        Err(error) => {
                            session_error.set(Some(error.message));
                            None
                        }
                    };
                    if let Some(id) = open {
                        router::redirect(route, Route::Conversation(id));
                    }
                });
            }
            Route::Conversation(id) => {
                let previous = active.get_untracked();
                let known = !forced && previous.as_deref() == Some(id.as_str());
                active.set(Some(id.clone()));
                if !known {
                    if let Some(previous) = previous.filter(|_| forced) {
                        chat.stop(previous);
                    } else if let Some(previous) = chat.session.get_value() {
                        chat.put_aside(&previous);
                    }
                    chat.leave();
                    tasks.set(Vec::new());
                    todos.set(Vec::new());
                    session_project.set(None);
                    missing.set(None);
                    loads.update_value(|load| *load += 1);
                    let load = loads.get_value();
                    spawn_local(async move {
                        let loaded = ipc::session_load(&id).await;
                        if loads.get_value() != load {
                            return;
                        }
                        chat.loading.set(false);
                        match loaded {
                            Ok(view) => {
                                missing.set(None);
                                session_project.set(view.project.clone());
                                chat.session.set_value(Some(id.clone()));
                                if chat.bring_back(&id) {
                                    chat.inbox.set(
                                        view.inbox
                                            .into_iter()
                                            .filter(|message| message.kind != "task")
                                            .collect(),
                                    );
                                    chat.drain();
                                    return;
                                }
                                hydrate(chat, &view.messages);
                                chat.usage.set(view.usage);
                                chat.inbox.set(
                                    view.inbox
                                        .into_iter()
                                        .filter(|message| message.kind != "task")
                                        .collect(),
                                );
                                chat.throughput
                                    .set(view.throughput.map(|throughput| Throughput {
                                        tokens: throughput.tokens,
                                        elapsed_ms: throughput.elapsed_ms,
                                        live: false,
                                    }));
                                chat.restored.set(view.pending_question.map(|pending| {
                                    QuestionCard {
                                        call_id: pending.call_id,
                                        questions: pending.questions,
                                    }
                                }));
                                chat.drain();
                                leptos::prelude::set_timeout(
                                    refresh_sessions,
                                    std::time::Duration::from_millis(0),
                                );
                            }
                            Err(error) => {
                                report_warn!("conversation could not be loaded: {}", error.message);
                                missing.set(Some(error.message));
                            }
                        }
                    });
                }
            }
            Route::Projects | Route::Skills | Route::Plugins | Route::Mcps | Route::Settings => {}
        }
    });
    Effect::new(move || {
        let generating = chat.generating.get();
        refresh_sessions();
        if !generating {
            leptos::prelude::set_timeout(refresh_sessions, std::time::Duration::from_millis(1_500));
            leptos::prelude::set_timeout(refresh_sessions, std::time::Duration::from_secs(6));
            leptos::prelude::set_timeout(refresh_sessions, std::time::Duration::from_secs(15));
            leptos::prelude::set_timeout(refresh_sessions, std::time::Duration::from_secs(22));
        }
    });
    let session_title = move || {
        active
            .get()
            .and_then(|id| {
                sessions
                    .get()
                    .into_iter()
                    .find(|session| session.id == id)
                    .map(|session| session.title)
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "New chat".to_owned())
    };
    let session_summary = Memo::new(move |_| {
        active
            .get()
            .and_then(|id| sessions.get().into_iter().find(|session| session.id == id))
    });
    let effective = RwSignal::new(None::<ipc::Settings>);
    Effect::new(move |_| {
        let project = session_project.get();
        effective.set(settings.with(|current| {
            current
                .as_ref()
                .map(|current| current.for_project(project.as_deref()))
        }));
    });
    let list_project = Memo::new(move |_| {
        if active.get().is_some() {
            session_project.get()
        } else {
            settings.with(|current| {
                current
                    .as_ref()
                    .and_then(|settings| settings.active_project.clone())
            })
        }
    });
    let input = NodeRef::<Textarea>::new();
    let question_waiting = Memo::new(move |_| {
        chat.restored.get().is_some()
            || chat.entries.with(|entries| {
                entries.iter().any(|entry| match entry {
                    Entry::Assistant { state, .. } => state.with(|current| {
                        !current.view.questions().is_empty()
                            || current
                                .view
                                .all_subagents()
                                .any(|child| !child.view.questions().is_empty())
                    }),
                    Entry::User { .. } | Entry::Notice { .. } => false,
                })
            })
    });
    let marks = Memo::new(move |_| {
        let mut marks = chat.marks.get();
        if let Some(session) = active.get()
            && chat.generating.get()
        {
            let mark = if question_waiting.get() {
                Mark::NeedsYou
            } else {
                Mark::Working
            };
            marks.insert(session, mark);
        }
        marks
    });
    let window_title = Memo::new(move |_| {
        let name = session_title();
        if question_waiting.get() {
            format!("Needs your answer - {name} - Barry Harness")
        } else if chat.generating.get() {
            format!("Working - {name} - Barry Harness")
        } else {
            format!("{name} - Barry Harness")
        }
    });
    Effect::new(move |_| {
        let title = window_title.get();
        document().set_title(&title);
        if !ipc::remote_mode() && !ipc::in_browser_only() {
            spawn_local(async move {
                if let Err(error) = ipc::window_title(&title).await {
                    report_warn!("the window title could not be changed: {}", error.message);
                }
            });
        }
    });
    let focus_input = move || {
        if let Some(element) = input.get_untracked()
            && let Err(error) = element.focus()
        {
            report_warn!("could not focus the message box: {error:?}");
        }
    };
    Effect::new(move |_| {
        if matches!(route.get(), Route::Conversation(_))
            && !chat.loading.get()
            && !compact_layout.get()
        {
            leptos::prelude::set_timeout(focus_message_box, std::time::Duration::from_millis(80));
        }
    });
    let stop = move || {
        if let Some(session) = active.get_untracked() {
            chat.stop(session);
        }
        focus_input();
    };
    let open_settings = move || {
        navigate(route, Route::Settings);
    };
    let new_chat = move || {
        spawn_local(async move {
            match ipc::session_new(None).await {
                Ok(view) => {
                    navigate(route, Route::Conversation(view.id));
                    refresh_sessions();
                }
                Err(error) => {
                    report_warn!("session could not be created: {}", error.message);
                }
            }
        });
        focus_input();
    };
    let compact = Callback::new(move |()| {
        if compacting.get_untracked() {
            return;
        }
        let Some(session) = active.get_untracked() else {
            chat.announcements
                .say("Open a conversation first.", Urgency::Terminal);
            return;
        };
        if chat.generating.get_untracked() {
            chat.announcements.say(
                "Wait for the current response to finish before compacting.",
                Urgency::Terminal,
            );
            return;
        }
        compacting.set(true);
        let announcements = chat.announcements;
        spawn_local(async move {
            match ipc::compact_session(&session).await {
                Ok(outcome) => announcements.say(outcome.message, Urgency::Terminal),
                Err(error) => {
                    announcements.say(format!("Error: {}", error.message), Urgency::Terminal);
                }
            }
            compacting.set(false);
            chat.drain();
        });
    });
    let find_open = RwSignal::new(false);
    let prompts_open = RwSignal::new(false);
    let palette_open = RwSignal::new(false);
    let shortcuts_open = RwSignal::new(false);
    let activity_open = RwSignal::new(false);
    let compare_open = RwSignal::new(false);
    let model_note = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        if let Some(note) = model_note.get() {
            workflow.say(note);
        }
    });
    let use_model = Callback::new(move |(provider, model): (String, String)| {
        persist(settings, session_project, model_note, move |current| {
            current.provider = provider;
            current.model = model;
        });
    });
    let focus_mode = RwSignal::new(false);
    let import_input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        active.track();
        find_open.set(false);
        prompts_open.set(false);
    });
    let add_to_draft = Callback::new(move |text: String| {
        draft.update(|draft| {
            if draft.trim().is_empty() {
                draft.clear();
            } else {
                draft.push_str("\n\n");
            }
            draft.push_str(&text);
        });
        focus_input();
    });
    let branch = Callback::new(move |(entry, after): (u64, bool)| {
        let Some(session) = active.get_untracked() else {
            return;
        };
        let spots = branches::spots(&chat.entries.get_untracked());
        spawn_local(async move {
            let points = match ipc::rewind_list(&session).await {
                Ok(points) => points,
                Err(error) => {
                    workflow.say(error.message);
                    return;
                }
            };
            let Some(spot) = branches::find(&spots, &points, entry, after) else {
                workflow.say("This message is not saved yet. Wait for the reply to finish, or open the conversation again.".to_owned());
                return;
            };
            match ipc::session_fork(&session, spot.index).await {
                Ok(view) => {
                    if let Some(text) = spot.text {
                        drafts.update_value(|drafts| {
                            drafts.insert(view.id.clone(), text);
                        });
                    }
                    navigate(route, Route::Conversation(view.id));
                    refresh_sessions();
                    chat.announcements
                        .say("Continued in a new conversation.", Urgency::Terminal);
                }
                Err(error) => workflow.say(error.message),
            }
        });
    });
    let refresh_list = Callback::new(move |()| refresh_sessions());
    let export = move |format: &'static str| {
        let Some(session) = active.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let said = match ipc::session_export(&session, format).await {
                Ok(path) => format!("Saved to {path}"),
                Err(error) => format!("Error: {}", error.message),
            };
            chat.announcements.say(said, Urgency::Terminal);
        });
    };
    let import = move |file: web_sys::File| {
        spawn_local(async move {
            let Some(text) = read_text(&file).await else {
                chat.announcements
                    .say("The file could not be read.", Urgency::Terminal);
                return;
            };
            match ipc::session_import(&text).await {
                Ok(view) => {
                    navigate(route, Route::Conversation(view.id));
                    refresh_sessions();
                    chat.announcements
                        .say("The conversation was imported.", Urgency::Terminal);
                }
                Err(error) => chat
                    .announcements
                    .say(format!("Error: {}", error.message), Urgency::Terminal),
            }
        });
    };
    let flip = move |flag: &'static str| {
        let Some(summary) = session_summary.get_untracked() else {
            return;
        };
        let (on, said) = match (flag, summary.pinned, summary.archived) {
            ("pinned", true, _) => (false, "Unpinned."),
            ("pinned", false, _) => (true, "Pinned to the top of the list."),
            (_, _, true) => (false, "Taken out of the archive."),
            _ => (true, "Moved to the archive."),
        };
        set_flag(summary.id, flag, on, refresh_list);
        chat.announcements.say(said, Urgency::Terminal);
    };
    let view_action = move |action: &str| -> bool {
        match action {
            "find" => find_open.set(true),
            "prompts" => prompts_open.set(true),
            "stats" => activity_open.set(true),
            "compare" => compare_open.set(true),
            "shortcuts" => shortcuts_open.set(true),
            "focus" => focus_mode.update(|on| *on = !*on),
            "pin" => flip("pinned"),
            "archive" => flip("archived"),
            "copy" => {
                copy_text(
                    chat.entries
                        .with_untracked(|entries| transcript(&session_title(), entries)),
                );
                chat.announcements
                    .say("The conversation was copied.", Urgency::Terminal);
            }
            "import" => {
                if let Some(input) = import_input.get_untracked() {
                    input.click();
                }
            }
            _ => return false,
        }
        true
    };
    let run_action = Callback::new(move |action: &'static str| {
        if view_action(action) {
            return;
        }
        let Some(session) = active.get_untracked() else {
            chat.announcements
                .say("Open a conversation first.", Urgency::Terminal);
            return;
        };
        if chat.generating.get_untracked() {
            chat.announcements.say(
                "Wait for the current response to finish first.",
                Urgency::Terminal,
            );
            return;
        }
        let announcements = chat.announcements;
        match action {
            "new" => new_chat(),
            "settings" => open_settings(),
            "compact" => compact.run(()),
            "rewind" => rewind_open.set(true),
            "fork" => spawn_local(async move {
                match ipc::session_fork(&session, None).await {
                    Ok(view) => {
                        navigate(route, Route::Conversation(view.id));
                        refresh_sessions();
                        announcements.say("Continued in a new conversation.", Urgency::Terminal);
                    }
                    Err(error) => {
                        announcements.say(format!("Error: {}", error.message), Urgency::Terminal);
                    }
                }
            }),
            "export" => export("markdown"),
            _ => {}
        }
    });
    let rewound = Callback::new(move |(outcome, mode): (ipc::RewindOutcome, &'static str)| {
        if mode != "code" {
            draft.set(outcome.prompt);
            reload.update(|tick| *tick += 1);
        }
        let note = match (mode, outcome.restored) {
            ("conversation", _) | (_, 0) => "Went back to that message.".to_owned(),
            (_, 1) => "Went back and restored 1 file.".to_owned(),
            (_, count) => format!("Went back and restored {count} files."),
        };
        chat.announcements.say(note, Urgency::Terminal);
        focus_input();
    });
    StoredValue::new_local(ipc::listen_menu(move |action| match action.as_str() {
        "settings" => open_settings(),
        "new_chat" => new_chat(),
        "compact" => compact.run(()),
        "about" => chat.announcements.say(
            concat!("Barry Harness, version ", env!("CARGO_PKG_VERSION")),
            Urgency::Terminal,
        ),
        other => report_warn!("unknown menu action: {other}"),
    }));
    let close_settings = Callback::new(move |()| {
        navigate(route, router::chat_route(active.get_untracked()));
        focus_input();
    });
    let move_session = move |forward: bool| {
        let project = list_project.get_untracked();
        let list = sessions.with_untracked(|list| {
            list.iter()
                .filter(|entry| entry.project == project && !entry.archived)
                .cloned()
                .collect()
        });
        let sort = view_prefs.with_untracked(|view| view.sort);
        let rows = arrange(list, sort, now_secs(), offset_minutes());
        let current = active.get_untracked();
        if let Some(id) = neighbour(&rows, current.as_deref(), forward) {
            navigate(route, Route::Conversation(id));
        }
    };
    let palette_commands = Callback::new(move |()| {
        let action = |label: &str, hint: &str, name: &'static str| {
            Command::new(label, hint, move || run_action.run(name))
        };
        let go = |label: &str, hint: &str, target: Route| {
            Command::new(label, hint, move || navigate(route, target.clone()))
        };
        let mut list = vec![
            Command::new("New conversation", "Ctrl+N", new_chat),
            action("Find in this conversation", "Ctrl+F", "find"),
            action("Pin or unpin this conversation", "/pin", "pin"),
            action(
                "Archive or unarchive this conversation",
                "/archive",
                "archive",
            ),
            action("Copy this conversation", "/copy", "copy"),
            action("Export as Markdown", "/export", "export"),
            Command::new("Export as HTML", "", move || export("html")),
            Command::new("Export as JSON", "", move || export("json")),
            action("Import a conversation", "/import", "import"),
            action("Branch this conversation", "/fork", "fork"),
            action("Rewind this conversation", "/rewind", "rewind"),
            action("Compact this conversation", "/compact", "compact"),
            action("Saved prompts", "/prompts", "prompts"),
            action("Statistics", "/stats", "stats"),
            action("Compare two models", "/compare", "compare"),
            action("Focus mode", "Ctrl+Shift+F", "focus"),
            action("Keyboard shortcuts", "F1", "shortcuts"),
            Command::new("Keep steps open after a reply", "On or off", move || {
                view_prefs.update(|view| view.keep_work_open = !view.keep_work_open);
            }),
            Command::new("Wrap long lines in code", "On or off", move || {
                view_prefs.update(|view| view.wrap_code = !view.wrap_code);
            }),
            go("Projects", "", Route::Projects),
            go("Skills", "Ctrl+K", Route::Skills),
            go("Plugins", "", Route::Plugins),
            go("MCP servers", "", Route::Mcps),
            go("Settings", "Ctrl+,", Route::Settings),
        ];
        for (width, value, label) in prefs::Width::ALL {
            list.push(Command::new(
                format!("Conversation width: {label}"),
                if view_prefs.with_untracked(|view| view.width.value()) == value {
                    "Now"
                } else {
                    ""
                },
                move || view_prefs.update(|view| view.width = width),
            ));
        }
        if chat.generating.get_untracked() {
            list.insert(0, Command::new("Stop the response", "Ctrl+.", stop));
        }
        sessions.with_untracked(|sessions| {
            for entry in sessions {
                let id = entry.id.clone();
                list.push(Command::new(
                    entry.title.clone(),
                    if entry.archived {
                        "Archived conversation"
                    } else {
                        "Conversation"
                    },
                    move || navigate(route, Route::Conversation(id.clone())),
                ));
            }
        });
        list
    });
    let shortcut = window_event_listener(ev::keydown, move |event| {
        if event.key() == "Escape"
            && compact_layout.get_untracked()
            && (rail.get_untracked()
                || workspace_open.get_untracked()
                || mobile_menu.get_untracked()
                || controls.get_untracked())
            && !event.default_prevented()
        {
            close_mobile();
            return;
        }
        if event.meta_key() || event.get_modifier_state("AltGraph") {
            return;
        }
        let code = event.code();
        let key = event.key();
        let resolved = Shortcut::resolve(Chord {
            code: &code,
            key: &key,
            modifiers: Modifiers::from_flags(event.ctrl_key(), event.shift_key(), event.alt_key()),
            composing: event.is_composing(),
        });
        if let Some(action) = resolved {
            let shows_chat = route.with_untracked(Route::shows_chat);
            if !shows_chat
                && matches!(
                    action,
                    Shortcut::Find
                        | Shortcut::Focus
                        | Shortcut::PreviousMessage
                        | Shortcut::NextMessage
                )
            {
                return;
            }
            event.prevent_default();
            if event.repeat() {
                return;
            }
            match action {
                Shortcut::NewSession => new_chat(),
                Shortcut::Settings => {
                    if matches!(route.get_untracked(), Route::Settings) {
                        close_settings.run(());
                    } else {
                        open_settings();
                    }
                }
                Shortcut::StopGenerating => stop(),
                Shortcut::Skills => navigate(route, Route::Skills),
                Shortcut::Subagents => subagents_open.update(|open| *open = !*open),
                Shortcut::SessionRail => rail.update(|open| *open = !*open),
                Shortcut::Palette => palette_open.update(|open| *open = !*open),
                Shortcut::Reference => shortcuts_open.update(|open| *open = !*open),
                Shortcut::Find => find_open.set(true),
                Shortcut::Focus => focus_mode.update(|on| *on = !*on),
                Shortcut::PreviousSession => move_session(false),
                Shortcut::NextSession => move_session(true),
                Shortcut::PreviousMessage => jump_message(chat.entries, false),
                Shortcut::NextMessage => jump_message(chat.entries, true),
            }
            return;
        }
        if key == "Escape" && subagents_open.get_untracked() {
            event.prevent_default();
            subagents_open.set(false);
            return;
        }
        if key == "Escape"
            && matches!(
                route.get_untracked(),
                Route::Settings | Route::Skills | Route::Plugins | Route::Mcps
            )
        {
            event.prevent_default();
            close_settings.run(());
        }
    });
    on_cleanup(move || shortcut.remove());
    view! {
        <a class="skip-link" href="#conversation">
            "Skip to conversation"
        </a>
        <a class="skip-link" href="#composer-input">
            "Skip to message box"
        </a>
        <Palette open=palette_open commands=palette_commands />
        <ShortcutsOverlay open=shortcuts_open />
        <ActivityOverlay open=activity_open session=active route=route />
        <CompareOverlay
            open=compare_open
            session=active
            settings=effective
            catalog=catalog
            question=Callback::new(move |()| {
                let typed = draft.get_untracked();
                if !typed.trim().is_empty() {
                    return typed;
                }
                chat.entries.with_untracked(|entries| {
                    entries
                        .iter()
                        .rev()
                        .find_map(|entry| match entry {
                            Entry::User { text, .. } => Some(text.clone()),
                            Entry::Assistant { .. } | Entry::Notice { .. } => None,
                        })
                        .unwrap_or_default()
                })
            })
            on_pick=use_model
        />
        <input
            type="file"
            accept=".json,application/json"
            class="visually-hidden"
            tabindex="-1"
            aria-label="Choose a conversation to import"
            node_ref=import_input
            on:change=move |_| {
                if let Some(input) = import_input.get_untracked() {
                    if let Some(file) = input.files().and_then(|files| files.get(0)) {
                        import(file);
                    }
                    input.set_value("");
                }
            }
        />
        <div class="app-shell" class:rail-hidden=move || !rail.get() class:menu-open=move || mobile_menu.get() class:controls-open=move || controls.get() class:focus-mode=move || focus_mode.get() && route.with(Route::shows_chat)>
            <SessionRail marks=marks on_close=Callback::new(move |()| close_mobile()) refresh=Callback::new(move |()| refresh_sessions()) sessions=sessions route=route session_error=session_error project=list_project.into() />
            <div class="app-main">
                <UpdateBanner updates=updates />
                {move || settings_error.get().map(|message| view! { <p class="settings-message" role="alert">{message}</p> })}
                <nav class="mobile-nav" aria-label="Main navigation">
                    <button type="button" class="button button-quiet" aria-expanded=move || rail.get().to_string()
                        on:click=move |_| {close_mobile(); rail.set(true);}>"Sessions"</button>
                    <button type="button" class="button button-quiet" aria-label="New session" on:click=move |_| {close_mobile(); new_chat();}>"+ New"</button>
                    <button type="button" class="button button-quiet" aria-pressed=move || controls.get().to_string()
                        on:click=move |_| {
                            let show = route.with_untracked(Route::shows_chat) && !controls.get_untracked() && !workspace_open.get_untracked() && !mobile_menu.get_untracked();
                            close_mobile();
                            if route.with_untracked(Route::shows_chat) {
                                controls.set(show);
                            } else {
                                navigate(route, router::chat_route(active.get_untracked()));
                            }
                        }>
                        {move || if route.with(Route::shows_chat) && !controls.get() && !workspace_open.get() && !mobile_menu.get() {"Controls"} else {"Chat"}}
                    </button>
                    <button type="button" class="button button-quiet" aria-expanded=move || mobile_menu.get().to_string()
                        on:click=move |_| {let show = !mobile_menu.get_untracked(); close_mobile(); mobile_menu.set(show);}>
                        {move || if mobile_menu.get() {"Close"} else {"Menu"}}
                    </button>
                </nav>
                <header class="app-header">
                    <div class="brand">
                        <button
                            type="button"
                            class="button button-quiet rail-toggle"
                            aria-pressed=move || rail.get().to_string()
                            aria-keyshortcuts="Control+B"
                            title="Show or hide the session list (Ctrl+B)"
                            aria-label="Show or hide the session list"
                            on:click=move |_| rail.update(|open| *open = !*open)
                        >
                            <span>"Sessions"</span>
                        </button>
                        <Icon name=IconName::LogoMark />
                        <span class="brand-name">"Barry Harness"</span>
                    </div>
                    <div class="header-actions">
                        <button type="button" class="button mobile-projects" on:click=move |_| navigate(route, Route::Projects)>"Projects"</button>
                        <SubagentsMenu
                            agents=subagents
                            session=active
                            open=subagents_open
                            announcements=chat.announcements
                        />
                        <button
                            type="button"
                            class="button"
                            aria-keyshortcuts="Control+K"
                            title="Skills (Ctrl+K)"
                            on:click=move |_| navigate(route, Route::Skills)
                        >
                            <span>"Skills"</span>
                        </button>
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| navigate(route, Route::Plugins)
                        >
                            <span>"Plugins"</span>
                        </button>
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| navigate(route, Route::Mcps)
                        >
                            <span>"MCPs"</span>
                        </button>
                        <button
                            type="button"
                            class="button"
                            aria-keyshortcuts="Control+Comma"
                            title="Settings (Ctrl+,)"
                            on:click=move |_| open_settings()
                        >
                            <Icon name=IconName::Settings />
                            <span>"Settings"</span>
                        </button>
                        <ThemePicker />
                    </div>
                </header>
                {move || match route.get() {
                    Route::Projects => view! {
                        <main id="main" class="screen">
                            <ProjectsView
                                settings=settings
                                projects=projects
                                session=active
                                session_project=session_project
                                route=route
                            />
                        </main>
                    }
                    .into_any(),
                    Route::Skills => view! {
                        <main id="main" class="screen">
                            <CatalogScreen kind=MarketplaceKind::Skills settings=settings />
                        </main>
                    }
                    .into_any(),
                    Route::Plugins => view! {
                        <main id="main" class="screen">
                            <CatalogScreen kind=MarketplaceKind::Plugins settings=settings />
                        </main>
                    }
                    .into_any(),
                    Route::Mcps => view! {
                        <main id="main" class="screen">
                            <CatalogScreen kind=MarketplaceKind::Mcps settings=settings />
                        </main>
                    }
                    .into_any(),
                    Route::Settings => view! {
                        <main id="main" class="screen">
                            <SettingsView
                                settings=settings
                                statuses=statuses
                                catalog=catalog
                                updates=updates
                                on_close=close_settings
                                close_requested=close_requested
                            />
                        </main>
                    }
                    .into_any(),
                    _ => {
                        let start_new = Callback::new(move |()| {
                            spawn_local(async move {
                                if let Ok(view) = ipc::session_new(None).await {
                                    router::redirect(route, Route::Conversation(view.id));
                                } else {
                                    router::redirect(route, Route::Root);
                                }
                            });
                        });
                        view! {
                        <div class="chat-workspace" class:workspace-closed=move || !workspace_open.get()>
                        <main id="main" class="chat">
                            <div class="chat-heading"><h1 class="chat-title" tabindex="-1" title=session_title>
                                {session_title}
                            </h1>
                            {move || active.get().map(|session|{
                                let target=StoredValue::new(session.clone());
                                view!{<crate::components::automations::Automations
                                    session=session
                                    project=session_project
                                    ready=Callback::new(move |()| {
                                        active.get_untracked().as_ref()==Some(&target.get_value())
                                            && chat.session.get_value()==active.get_untracked()
                                            && missing.get_untracked().is_none()
                                            && !chat.loading.get_untracked()
                                            && !chat.generating.get_untracked()
                                            && !chat.stopping.get_untracked()
                                            && !chat.compacting.get_untracked()
                                            && !question_waiting.get_untracked()
                                            && chat.queued.with_untracked(Vec::is_empty)
                                    })
                                    send=Callback::new(move |text:String|chat.send(Some(target.get_value()),text,Vec::new()))
                                />}
                            })}
                            <Show when=move || focus_mode.get()>
                                <button type="button" class="button button-quiet focus-leave" title="Ctrl+Shift+F" on:click=move |_| focus_mode.set(false)>"Leave focus mode"</button>
                            </Show>
                            <button type="button" class="button button-quiet palette-open" aria-keyshortcuts="Control+Shift+P" title="Command palette (Ctrl+Shift+P)" on:click=move |_| palette_open.set(true)>"Commands"</button>
                            <button type="button" class="button button-quiet workspace-toggle" aria-expanded=move || workspace_open.get().to_string() on:click=move |_| workspace_open.update(|value| *value = !*value)>"Workspace"</button></div>
                            <Show
                                when=move || missing.get().is_none()
                                fallback=move || view! {
                                    <section class="empty-state" role="status">
                                        <Icon name=IconName::LogoMark />
                                        <p class="empty-state-title">"This conversation is not here"</p>
                                        <p>{move || missing.get().unwrap_or_default()}</p>
                                        <button
                                            type="button"
                                            class="button"
                                            on:click=move |_| start_new.run(())
                                        >
                                            "Start a new conversation"
                                        </button>
                                    </section>
                                }
                            >
                                <ProjectBar
                                    settings=settings
                                    projects=projects
                                    session=active
                                    project=session_project
                                    route=route
                                />
                                <ConversationView
                                    entries=chat.entries
                                    session=active
                                    title=Signal::derive(session_title)
                                    retry=retry
                                    on_edit=add_to_draft
                                    on_quote=add_to_draft
                                    on_branch=branch
                                    reader=chat.reader
                                    find_open=find_open
                                    generating=chat.generating.into()
                                />
                                {move || {
                                    chat.restored
                                        .get()
                                        .map(|card| {
                                            let answer_card = card.clone();
                                            let answer = Callback::new(
                                                move |answers: Vec<Vec<String>>| {
                                                    let Some(session) = active.get_untracked() else {
                                                        return;
                                                    };
                                                    let text = restored_answer_text(
                                                        &answer_card,
                                                        &answers,
                                                    );
                                                    chat.restored.set(None);
                                                    let clear = session.clone();
                                                    spawn_local(async move {
                                                        let _ =
                                                            ipc::session_question_clear(&clear)
                                                                .await;
                                                    });
                                                    chat.send(
                                                        Some(session),
                                                        text,
                                                        Vec::new(),
                                                    );
                                                },
                                            );
                                            let dismiss = Callback::new(move |()| {
                                                let Some(session) = active.get_untracked() else {
                                                    return;
                                                };
                                                chat.restored.set(None);
                                                spawn_local(async move {
                                                    let _ = ipc::session_question_clear(&session)
                                                        .await;
                                                });
                                            });
                                            view! {
                                                <div class="restored-question">
                                                    <QuestionCardView
                                                        state=None
                                                        session=active
                                                        card=card
                                                        on_answer=Some(answer)
                                                        on_dismiss=Some(dismiss)
                                                    />
                                                </div>
                                            }
                                        })
                                }}
                                {move || {
                                    let inbox = chat.inbox.get();
                                    (!inbox.is_empty())
                                        .then(|| {
                                            view! {
                                                <section class="agent-inbox" aria-label="Agent messages">
                                                    <h2 class="screen-title">"Agent messages"</h2>
                                                    <ul>
                                                        {inbox
                                                            .iter()
                                                            .map(|message| {
                                                                let sender = message
                                                                    .from_role
                                                                    .clone()
                                                                    .unwrap_or_else(|| "agent".to_owned());
                                                                view! {
                                                                    <li>
                                                                        <p class="message-meta">
                                                                            <span class="sender">{sender}</span>
                                                                            <span>{format!(" from {}", message.from_session)}</span>
                                                                        </p>
                                                                        <p>{message.text.clone()}</p>
                                                                    </li>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </ul>
                                                </section>
                                            }
                                        })
                                }}
                                <PowerShellPanel terminal=chat.terminal workspace_open=workspace_open />
                                <Show
                                    when=move || !question_waiting.get()
                                    fallback=move || view! {
                                        <p class="composer-waiting" role="status">
                                            "Answer the question above to continue."
                                        </p>
                                    }
                                >
                                {workflow.view()}
                                <Composer
                                    compact_layout=compact_layout
                                    recording=Signal::derive(move||workflow.recording.get().is_some())
                                    on_dictate=Callback::new(move |()|workflow.toggle_voice())
                                    generating=chat.generating.into()
                                    loading=chat.loading.into()
                                    input=input
                                    on_send=Callback::new(move |(text, attachments): (String, Vec<Attachment>)| -> bool {
                                        if let Some(accepted)=workflow.submit(&text,!attachments.is_empty()){return accepted;}
                                        if let Some(action) = slash_action(&text) {
                                            run_action.run(action);
                                            return true;
                                        }
                                        let accepted = chat.send(active.get_untracked(), text, attachments);
                                        if accepted {
                                            focus_input();
                                        } else {
                                            chat.announcements.say(
                                                "Open a conversation first, or wait for the current response.",
                                                Urgency::Terminal,
                                            );
                                        }
                                        accepted
                                    })
                                    on_queue=Callback::new(move |(text, attachments): (String, Vec<Attachment>)| -> bool {
                                        if let Some(accepted)=workflow.submit(&text,!attachments.is_empty()){return accepted;}
                                        if let Some(action) = slash_action(&text) {
                                            run_action.run(action);
                                            return true;
                                        }
                                        let held = !attachments.is_empty() || text.trim_start().starts_with('/');
                                        let accepted = chat.queue(text, attachments);
                                        if accepted {
                                            chat.announcements.say(
                                                if held {
                                                    "Message queued for the next turn."
                                                } else {
                                                    "Message queued. The agent reads it at its next step."
                                                },
                                                Urgency::Lifecycle,
                                            );
                                            focus_input();
                                        }
                                        accepted
                                    })
                                    on_edit_queued=Callback::new(move |id: u64| {
                                        withdraw(id, true);
                                        focus_input();
                                    })
                                    on_remove_queued=Callback::new(move |id: u64| withdraw(id, false))
                                    queued=chat.queued
                                    on_stop=Callback::new(move |()| stop())
                                    draft=draft
                                    files=files
                                    commands=commands
                                    session=active
                                    prompts_open=prompts_open
                                    on_insert=add_to_draft
                                    history=Callback::new(move |()| {
                                        chat.entries.with_untracked(|entries| {
                                            entries
                                                .iter()
                                                .filter_map(|entry| match entry {
                                                    Entry::User { text, .. } => Some(text.clone()),
                                                    Entry::Assistant { .. } | Entry::Notice { .. } => None,
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                    })
                                />
                                </Show>
                                <RewindPanel session=active open=rewind_open on_done=rewound />
                                <ComposerToolbar
                                    stored=settings
                                    settings=effective
                                    project=session_project
                                    catalog=catalog
                                    on_open_settings=Callback::new(move |()| open_settings())
                                />
                                <StatusBar codex_revision=catalog.codex_revision usage=chat.usage throughput=chat.throughput settings=effective summary=session_summary.into() compacting=compacting.into() on_compact=compact />
                                <TodoPanel todos=todos session=active generating=chat.generating.into() />
                                <TasksPanel tasks=tasks session=active />
                            </Show>
                        </main>
                        <WorkspacePanel session=active project=session_project generating=chat.generating.into() open=workspace_open settings=effective tasks=tasks todos=todos usage=chat.usage summary=session_summary.into() />
                        </div>
                        }
                    }
                    .into_any(),
                }}
                <AnnouncerRegion announcements=chat.announcements />
            </div>
        </div>
    }
}
