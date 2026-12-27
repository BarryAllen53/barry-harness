use bh_types::ipc::{CloseReason, MediaPlayback, ToolDecision};
use leptos::{html::Div, prelude::*, task::spawn_local};

use crate::{
    components::{
        icon::{Icon, IconName},
        question::QuestionCardView,
    },
    ipc,
    logic::{
        output_tail::tail,
        reducer::{QuestionCard, Step, SubagentView, ToolExit, ToolLine, ToolState, TurnView},
        transcript::{Ending, FinalMessage, paragraphs, reasoning_label},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub label: String,
    pub iso: String,
}

impl Stamp {
    pub fn now() -> Self {
        let date = js_sys::Date::new_0();
        Self {
            label: format!("{:02}:{:02}", date.get_hours(), date.get_minutes()),
            iso: String::from(date.to_iso_string()),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AssistantState {
    pub view: TurnView,
    pub final_message: Option<FinalMessage>,
}

#[derive(Clone)]
pub enum Entry {
    User {
        id: u64,
        stamp: Stamp,
        text: String,
        attachments: Vec<String>,
    },
    Assistant {
        id: u64,
        stamp: Stamp,
        state: RwSignal<AssistantState>,
    },
    Notice {
        id: u64,
        stamp: Stamp,
        text: String,
    },
}

impl Entry {
    fn id(&self) -> u64 {
        match self {
            Self::User { id, .. } | Self::Assistant { id, .. } | Self::Notice { id, .. } => *id,
        }
    }

    fn track(&self) {
        if let Self::Assistant { state, .. } = self {
            state.track();
        }
    }
}

const FOLLOW_THRESHOLD_PX: i32 = 32;

#[component]
pub fn Conversation(
    entries: RwSignal<Vec<Entry>>,
    session: RwSignal<Option<String>>,
    title: Signal<String>,
    retry: Callback<()>,
    generating: Signal<bool>,
) -> impl IntoView {
    let log = NodeRef::<Div>::new();
    let following = RwSignal::new(true);
    let scroll_scheduled = StoredValue::new(false);
    let scroll_to_latest = move || {
        if let Some(element) = log.get_untracked() {
            element.set_scroll_top(element.scroll_height());
        }
    };
    Effect::new(move || {
        entries.with(|list| list.last().map(Entry::track));
        if following.get_untracked() && !scroll_scheduled.get_value() {
            scroll_scheduled.set_value(true);
            request_animation_frame(move || {
                if scroll_scheduled.try_get_value().is_some() {
                    scroll_scheduled.set_value(false);
                    if following.get_untracked() {
                        scroll_to_latest();
                    }
                }
            });
        }
    });
    let on_scroll = move |_| {
        if let Some(element) = log.get_untracked() {
            let distance = element.scroll_height() - element.scroll_top() - element.client_height();
            following.set(distance <= FOLLOW_THRESHOLD_PX);
        }
    };
    view! {
        <div
            class="conversation"
            id="conversation"
            role="log"
            aria-live="off"
            aria-label=move || format!("Conversation: {}", title.get())
            tabindex="-1"
            node_ref=log
            on:scroll=on_scroll
        >
            <h2 class="visually-hidden">"Conversation"</h2>
            <Show when=move || entries.with(Vec::is_empty)>
                <div class="empty-state">
                    <Icon name=IconName::LogoMark />
                    <p class="empty-state-title">"What should we work on?"</p>
                </div>
            </Show>
            <ol class="messages">
                <For each=move || entries.get() key=Entry::id let(entry)>
                    <li>{render_entry(entry, session, retry)}</li>
                </For>
            </ol>
        </div>
        <Show when=move || !following.get() && entries.with(|list| !list.is_empty())>
            <button
                type="button"
                class="button jump-latest"
                on:click=move |_| {
                    following.set(true);
                    scroll_to_latest();
                }
            >
                <Icon name=IconName::ChevronDown />
                <span>{move || if generating.get() { "New output below" } else { "Jump to latest" }}</span>
            </button>
        </Show>
    }
}

fn render_entry(entry: Entry, session: RwSignal<Option<String>>, retry: Callback<()>) -> AnyView {
    match entry {
        Entry::User {
            id,
            stamp,
            text,
            attachments,
        } => {
            let has_attachments = !attachments.is_empty();
            view! {
            <article
                class="message message-user"
                id=format!("message-{id}")
                aria-labelledby=format!("message-{id}-heading")
            >
                <h3 class="visually-hidden" id=format!("message-{id}-heading")>
                    {format!("You, {}", stamp.label)}
                </h3>
                <p class="message-meta" aria-hidden="true">
                    <span class="sender">"You"</span>
                    <time datetime=stamp.iso>{stamp.label.clone()}</time>
                </p>
                <div class="message-body">
                    {paragraphs(&text)
                        .into_iter()
                        .map(|paragraph| view! { <p>{paragraph}</p> })
                        .collect_view()}
                </div>
                <Show when=move || has_attachments>
                    <ul class="attachment-tray message-attachment-tray" aria-label="Attachments">
                        {attachments
                            .iter()
                            .map(|name| view! {
                                <li class="attachment-chip">
                                    <Icon name=IconName::File />
                                    <span>{name.clone()}</span>
                                </li>
                            })
                            .collect_view()}
                    </ul>
                </Show>
            </article>
            }
            .into_any()
        }
        Entry::Assistant { id, stamp, state } => {
            assistant_article(id, stamp, state, session, retry)
        }
        Entry::Notice { id, stamp, text } => view! {
            <article class="message message-notice" id=format!("message-{id}")>
                <p class="message-meta" aria-hidden="true">
                    <span class="sender">"Background task"</span>
                    <span class="event-meta">{stamp.label}</span>
                </p>
                <p class="message-text">{text}</p>
            </article>
        }
        .into_any(),
    }
}

fn assistant_article(
    id: u64,
    stamp: Stamp,
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    retry: Callback<()>,
) -> AnyView {
    let busy = move || state.with(|current| current.final_message.is_none());
    let has_steps = move || state.with(|current| current.view.has_steps());
    view! {
        <article
            class="message message-assistant"
            id=format!("message-{id}")
            aria-labelledby=format!("message-{id}-heading")
            aria-busy=move || if busy() { "true" } else { "false" }
        >
            <h3 class="visually-hidden" id=format!("message-{id}-heading")>
                {format!("Barry, {}", stamp.label)}
            </h3>
            <p class="message-meta" aria-hidden="true">
                <Icon name=IconName::LogoMark />
                <span class="sender">"Barry"</span>
                <time datetime=stamp.iso>{stamp.label.clone()}</time>
            </p>
            {move || state.with(|current| {
                if current.final_message.is_some() {
                    return None;
                }
                current.view.waiting_label().map(|label| view! {
                    <p class="chip chip-running">
                        <Icon name=IconName::Spinner />
                        <span>{label.to_owned()}</span>
                    </p>
                })
            })}
            <Show when=has_steps>{steps_section(state, session)}</Show>
            {question_section(state, session)}
            <Show when=move || busy()>
                {move || approval_section(state, session)}
            </Show>
            {move || state.with(final_ending)}
            {move || message_actions(state, retry)}
        </article>
    }
    .into_any()
}

fn message_actions(state: RwSignal<AssistantState>, retry: Callback<()>) -> Option<AnyView> {
    let failed = state.with(|current| {
        matches!(
            current
                .final_message
                .as_ref()
                .map(|message| &message.ending),
            Some(Ending::Failed(_) | Ending::CutOff | Ending::NoAnswer)
        )
    });
    let text = state.with(|current| {
        current
            .final_message
            .as_ref()
            .map(|message| message.paragraphs.join("\n\n"))
            .filter(|text| !text.is_empty())
    });
    if !failed && text.is_none() {
        return None;
    }
    let copy = text.map(StoredValue::new);
    Some(
        view! {
            <div class="message-actions">
                {copy
                    .map(|text| {
                        view! {
                            <button
                                type="button"
                                class="button button-quiet"
                                on:click=move |_| copy_text(text.get_value())
                            >
                                "Copy answer"
                            </button>
                        }
                    })}
                {failed
                    .then(|| {
                        view! {
                            <button
                                type="button"
                                class="button button-quiet"
                                on:click=move |_| retry.run(())
                            >
                                "Try again"
                            </button>
                        }
                    })}
            </div>
        }
        .into_any(),
    )
}

fn steps_section(state: RwSignal<AssistantState>, session: RwSignal<Option<String>>) -> AnyView {
    let steps = Memo::new(move |_| state.with(|current| current.view.steps()));
    view! {
        <div class="message-body">
            {move || {
                state
                    .with(|current| {
                        let tools = current.view.tool_count();
                        (current.final_message.is_some() && tools > 1).then_some(tools)
                    })
                    .map(|tools| view! { <p class="tool-summary">{format!("{tools} tool calls")}</p> })
            }}
            <For each=move || steps.get() key=step_key let:step>
                {render_step(state, session, step)}
            </For>
        </div>
    }
    .into_any()
}

pub(crate) fn question_section(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
) -> AnyView {
    view! {
        <div class="questions">
            <For
                each=move || state.with(|current| current.view.questions())
                key=|card| card.call_id.clone()
                let:card
            >
                {question_card(state, session, &card)}
            </For>
        </div>
    }
    .into_any()
}

fn question_card(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    card: &QuestionCard,
) -> AnyView {
    view! {
        <QuestionCardView
            state=Some(state)
            session=session
            card=card.clone()
            on_answer=None
            on_dismiss=None
        />
    }
    .into_any()
}

fn step_key(step: &Step) -> String {
    match step {
        Step::Reasoning(index) => format!("reasoning-{index}"),
        Step::Text(index) => format!("text-{index}"),
        Step::Tool(key) => format!("tool-{key}"),
    }
}

fn render_step(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    step: Step,
) -> AnyView {
    match step {
        Step::Reasoning(index) => reasoning_step(state, index),
        Step::Text(index) => {
            let text = Memo::new(move |_| {
                state
                    .with(|current| current.view.text_at(index))
                    .unwrap_or_default()
            });
            crate::logic::markdown::view(text).into_any()
        }
        Step::Tool(key) => {
            let line = live_tool_line(state, &key);
            let card_key = key.clone();
            let child_key = key;
            let card = Memo::new(move |_| {
                state.with(|current| {
                    let line = current.view.tool_ref(&card_key)?;
                    current
                        .view
                        .approval_cards()
                        .iter()
                        .find(|card| card.call_id == line.call_id)
                        .cloned()
                })
            });
            let child_id = Memo::new(move |_| {
                state.with(|current| {
                    current
                        .view
                        .tool_ref(&child_key)
                        .map(|line| line.call_id.clone())
                })
            });
            view! {
                {line}
                {move || card.get().map(|card| approval_card(state, session, &card))}
                {move || child_id.get().map(|id| subagent_activity(state, session, id))}
            }
            .into_any()
        }
    }
}

fn reasoning_step(state: RwSignal<AssistantState>, index: u64) -> AnyView {
    let block = Memo::new(move |_| state.with(|current| current.view.reasoning_at(index)));
    let expanded = RwSignal::new(false);
    let streaming = move || {
        block.with(|block| block.as_ref().is_some_and(|block| !block.done))
            && state.with(|current| current.final_message.is_none())
    };
    view! {
        <details class="reasoning">
            <summary on:click=move |_| expanded.update(|value| *value = !*value)>
                <Icon name=IconName::Brain />
                <span>
                    {move || {
                        reasoning_label(block.with(|block| block.as_ref().and_then(|block| block.elapsed_ms)))
                    }}
                </span>
            </summary>
            <div class="reasoning-body" aria-hidden=move || if streaming() { "true" } else { "false" }>
                {move || expanded.get().then(|| block.with(|block| block.as_ref().map_or_default(|block| block.text.clone())))}
            </div>
        </details>
    }
    .into_any()
}

fn subagent_activity(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    parent_call_id: String,
) -> AnyView {
    let parent = StoredValue::new(parent_call_id);
    view! {
        <div class="subagents">
            <For
                each=move || state.with(|current| current.view.subagents(&parent.get_value()))
                key=|child| child.run_id.clone()
                let:child
            >
                {child_panel(state, session, &child)}
            </For>
        </div>
    }
    .into_any()
}

fn child_panel(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    child: &SubagentView,
) -> AnyView {
    let run_id = child.run_id.clone();
    let label = format!("{} agent · {}", child.role, child.run_id);
    let stop_label = format!("Stop {} agent {}", child.role, child.run_id);
    let tools_run = run_id.clone();
    let cards_run = run_id.clone();
    let questions_run = run_id.clone();
    let running_run = run_id.clone();
    let stop_run = StoredValue::new(run_id.clone());
    let ending_run = run_id;
    let stopping = RwSignal::new(false);
    let running = move || {
        state.with(|current| {
            current
                .view
                .subagent(&running_run)
                .is_some_and(|child| child.running())
        })
    };
    let stop = move |_| {
        stopping.set(true);
        let id = stop_run.get_value();
        let session_id = session.get_untracked();
        spawn_local(async move {
            let stopped = match session_id {
                Some(session_id) => ipc::task_stop(&session_id, &id).await.unwrap_or(false),
                None => false,
            };
            if !stopped {
                stopping.set(false);
            }
        });
    };
    view! {
        <details class="subagent" open=true>
            <summary class="subagent-head">{label}</summary>
            <p class="subagent-state" role="status">
                {move || {
                    state
                        .with(|current| current.view.subagent(&ending_run))
                        .map_or_else(
                            || "working".to_owned(),
                            |child| match child.view.outcome() {
                                None => "working".to_owned(),
                                Some(CloseReason::Completed { .. }) => "finished".to_owned(),
                                Some(CloseReason::Cancelled) => "stopped".to_owned(),
                                Some(CloseReason::Failed { error }) => format!("failed: {}", error.message),
                            },
                        )
                }}
            </p>
            <Show when=running>
                <button
                    type="button"
                    class="button button-quiet subagent-stop"
                    aria-label=stop_label.clone()
                    prop:disabled=move || stopping.get()
                    on:click=stop
                >
                    {move || if stopping.get() { "Stopping" } else { "Stop" }}
                </button>
            </Show>
            <For
                each=move || {
                    state
                        .with(|current| current.view.subagent(&tools_run))
                        .map_or_default(|child| child.view.tools())
                }
                key=|line| line.call_id.clone()
                let:line
            >
                {tool_line(&line)}
            </For>
            <For
                each=move || {
                    state
                        .with(|current| current.view.subagent(&cards_run))
                        .map_or_default(|child| child.view.approvals())
                }
                key=|card| card.call_id.clone()
                let:card
            >
                {approval_card(state, session, &card)}
            </For>
            <For
                each=move || {
                    state
                        .with(|current| current.view.subagent(&questions_run))
                        .map_or_default(|child| child.view.questions())
                }
                key=|card| card.call_id.clone()
                let:card
            >
                {question_card(state, session, &card)}
            </For>
        </details>
    }
    .into_any()
}

pub(crate) fn copy_text(text: String) {
    spawn_local(async move {
        let Some(clipboard) = web_sys::window().map(|window| window.navigator().clipboard()) else {
            return;
        };
        let promise = clipboard.write_text(&text);
        if wasm_bindgen_futures::JsFuture::from(promise).await.is_err() {
            report_warn!("the text could not be copied");
        }
    });
}

fn tool_field<T>(
    state: RwSignal<AssistantState>,
    key: &str,
    pick: impl Fn(&ToolLine) -> T + Send + Sync + 'static,
) -> Memo<Option<T>>
where
    T: PartialEq + Send + Sync + 'static,
{
    let key = key.to_owned();
    Memo::new(move |_| state.with(|current| current.view.tool_ref(&key).map(&pick)))
}

fn live_tool_line(state: RwSignal<AssistantState>, key: &str) -> AnyView {
    let tool_state = tool_field(state, key, |line| line.state);
    let name = tool_field(state, key, |line| line.name.clone());
    let title = tool_field(state, key, |line| line.preview.title.clone());
    let command = tool_field(state, key, |line| line.preview.command.clone());
    let diff = tool_field(state, key, |line| line.preview.diff.clone());
    let note = tool_field(state, key, |line| line.preview.note.clone());
    let media = tool_field(state, key, |line| line.preview.media.clone());
    let stdout = tool_field(state, key, |line| tail(&line.stdout, 500));
    let stderr = tool_field(state, key, |line| tail(&line.stderr, 500));
    let exit = tool_field(state, key, |line| line.exit);
    view! {
        <details class=move || match tool_state.get() {
            Some(ToolState::Running) => "tool-line running",
            Some(ToolState::Ok) => "tool-line ok",
            Some(ToolState::Denied) => "tool-line denied",
            _ => "tool-line failed",
        }>
            <summary>
                <span class="tool-name">{move || name.get().unwrap_or_default()}</span>
                <span class="tool-state">{move || tool_state.get().map_or_default(state_label)}</span>
                <span class="tool-title">{move || title.get().unwrap_or_default()}</span>
            </summary>
            {move || command.get().flatten().map(|command| {
                let copy = command.clone();
                view! { <div class="tool-command-block"><pre class="tool-command">{command}</pre>
                    <button type="button" class="button button-quiet tool-copy" aria-label="Copy the command" on:click=move |_| copy_text(copy.clone())>"Copy command"</button>
                </div> }
            })}
            {move || diff.get().flatten().map(|diff| view! { <pre class="tool-diff">{diff}</pre> })}
            {move || note.get().flatten().map(|note| view! { <p class="tool-note">{note}</p> })}
            {move || media.get().flatten().map(|media| media_player(&media))}
            {move || { let text = stdout.get().unwrap_or_default(); (!text.is_empty()).then(|| view! { <ToolOutput text=text stderr=false /> }) }}
            {move || { let text = stderr.get().unwrap_or_default(); (!text.is_empty()).then(|| view! { <ToolOutput text=text stderr=true /> }) }}
            {move || exit.get().flatten().map(|exit| view! { <p class="tool-exit">{exit_label(exit)}</p> })}
        </details>
    }.into_any()
}

fn tool_line(line: &ToolLine) -> AnyView {
    let class = match line.state {
        ToolState::Running => "tool-line running",
        ToolState::Ok => "tool-line ok",
        ToolState::Denied => "tool-line denied",
        ToolState::Failed => "tool-line failed",
    };
    view! {
        <details class=class>
            <summary>
                <span class="tool-name">{line.name.clone()}</span>
                <span class="tool-state">{state_label(line.state)}</span>
                <span class="tool-title">{line.preview.title.clone()}</span>
            </summary>
            {line
                .preview
                .command
                .clone()
                .map(|command| {
                    let copy = command.clone();
                    view! {
                        <div class="tool-command-block">
                            <pre class="tool-command">{command}</pre>
                            <button
                                type="button"
                                class="button button-quiet tool-copy"
                                aria-label="Copy the command"
                                on:click=move |_| copy_text(copy.clone())
                            >
                                "Copy command"
                            </button>
                        </div>
                    }
                })}
            {line
                .preview
                .diff
                .clone()
                .map(|diff| view! { <pre class="tool-diff">{diff}</pre> })}
            {line
                .preview
                .note
                .clone()
                .map(|note| view! { <p class="tool-note">{note}</p> })}
            {line.preview.media.as_ref().map(media_player)}
            {(!line.stdout.is_empty())
                .then(|| view! { <ToolOutput text=tail(&line.stdout, 500) stderr=false /> })}
            {(!line.stderr.is_empty())
                .then(|| view! { <ToolOutput text=tail(&line.stderr, 500) stderr=true /> })}
            {line.exit.map(|exit| view! { <p class="tool-exit">{exit_label(exit)}</p> })}
        </details>
    }
    .into_any()
}

fn media_player(media: &MediaPlayback) -> AnyView {
    let title = if media.title.is_empty() {
        media.src.clone()
    } else {
        media.title.clone()
    };
    let src = media.src.clone();
    if media.kind == "video" {
        view! {
            <figure class="tool-media">
                <figcaption class="tool-media-title">{title}</figcaption>
                <video class="tool-media-player" controls=true preload="metadata" src=src></video>
            </figure>
        }
        .into_any()
    } else {
        view! {
            <figure class="tool-media">
                <figcaption class="tool-media-title">{title}</figcaption>
                <audio class="tool-media-player" controls=true preload="metadata" src=src></audio>
            </figure>
        }
        .into_any()
    }
}

#[component]
fn ToolOutput(text: String, stderr: bool) -> impl IntoView {
    let body = NodeRef::<Div>::new();
    let jump = move || {
        if let Some(element) = body.get() {
            element.set_scroll_top(element.scroll_height());
        }
    };
    let class = if stderr {
        "tool-output stderr"
    } else {
        "tool-output"
    };
    view! {
        <div class="tool-output-wrap">
            <div class="tool-output-controls">
                <button type="button" class="button button-quiet" on:click=move |_| jump()>
                    "Jump to end"
                </button>
            </div>
            <div class=class node_ref=body>
                {text}
            </div>
        </div>
    }
}

fn exit_label(exit: ToolExit) -> String {
    let code = exit
        .code
        .map_or_else(|| "no exit code".to_owned(), |code| format!("exit {code}"));
    let seconds = exit.duration_ms / 1000;
    let tenths = (exit.duration_ms % 1000) / 100;
    let cut = if exit.truncated {
        ", output truncated"
    } else {
        ""
    };
    format!("{code}, {seconds}.{tenths}s{cut}")
}

fn state_label(state: ToolState) -> &'static str {
    match state {
        ToolState::Running => "running",
        ToolState::Ok => "done",
        ToolState::Denied => "denied",
        ToolState::Failed => "failed",
    }
}

fn approval_section(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
) -> Option<AnyView> {
    let cards = state.with(|current| current.view.unplaced_approvals());
    if cards.is_empty() {
        return None;
    }
    Some(
        view! {
            <div class="approvals">
                <For each=move || state.with(|current| current.view.unplaced_approvals()) key=|card| card.call_id.clone() let:card>
                    {approval_card(state, session, &card)}
                </For>
            </div>
        }
        .into_any(),
    )
}

fn decide(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    call_id: String,
) -> impl Fn(ToolDecision) + Copy + Send + Sync + 'static {
    let call_id = StoredValue::new(call_id);
    move |decision: ToolDecision| {
        let call_id = call_id.get_value();
        let _ = state.try_update(|current| current.view.resolve(&call_id, decision));
        let session_id = session.get_untracked();
        spawn_local(async move {
            if let Some(session_id) = session_id {
                let _ = ipc::tool_decide(&session_id, &call_id, decision).await;
            }
        });
    }
}

pub(crate) fn approval_card(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    card: &crate::logic::reducer::ApprovalCard,
) -> AnyView {
    let click_allow = decide(state, session, card.call_id.clone());
    let click_session = decide(state, session, card.call_id.clone());
    let click_deny = decide(state, session, card.call_id.clone());
    let key_allow = decide(state, session, card.call_id.clone());
    let key_deny = decide(state, session, card.call_id.clone());
    let shell = card.name == "run_shell"
        && !card
            .preview
            .note
            .as_deref()
            .is_some_and(|note| note.starts_with("Security review: "));
    view! {
        <div
            class="approval-card"
            tabindex="0"
            on:keydown=move |event| match event.key().as_str() {
                "y" => {
                    event.prevent_default();
                    key_allow(ToolDecision::Allow);
                }
                "n" | "Escape" => {
                    event.prevent_default();
                    key_deny(ToolDecision::Deny);
                }
                _ => {}
            }
        >
            <p class="approval-tool">{card.name.clone()}</p>
            <p class="approval-title">{card.preview.title.clone()}</p>
            {card
                .preview
                .path
                .clone()
                .map(|path| view! { <p class="approval-path">{path}</p> })}
            {card
                .preview
                .command
                .clone()
                .map(|command| view! { <pre class="approval-command">{command}</pre> })}
            {card
                .preview
                .diff
                .clone()
                .map(|diff| view! { <pre class="approval-diff">{diff}</pre> })}
            {card
                .preview
                .note
                .clone()
                .map(|note| view! { <p class="approval-note">{note}</p> })}
            <div class="approval-actions">
                <button
                    type="button"
                    class="button"
                    on:click=move |_| click_allow(ToolDecision::Allow)
                >
                    "Allow"
                </button>
                <Show when=move || shell>
                    <button
                        type="button"
                        class="button button-quiet"
                        on:click=move |_| click_session(ToolDecision::AllowSession)
                    >
                        "Allow for this session"
                    </button>
                </Show>
                <button
                    type="button"
                    class="button button-quiet"
                    on:click=move |_| click_deny(ToolDecision::Deny)
                >
                    "Deny"
                </button>
            </div>
        </div>
    }
    .into_any()
}

fn final_ending(state: &AssistantState) -> Option<AnyView> {
    let message = state.final_message.as_ref()?;
    match &message.ending {
        Ending::Failed(error) => Some(
            view! {
                <div class="message-error">
                    <Icon name=IconName::Error />
                    <div>
                        <p class="message-error-title">"Request failed"</p>
                        <p>{error.message.clone()}</p>
                    </div>
                </div>
            }
            .into_any(),
        ),
        _ => message.chip().map(|label| {
            view! {
                <p class="chip">
                    <Icon name=IconName::Stop />
                    <span>{label}</span>
                </p>
            }
            .into_any()
        }),
    }
}
