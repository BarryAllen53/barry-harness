use bh_types::ipc::{CloseReason, MediaPlayback, ToolDecision};
use leptos::{html::Div, prelude::*, task::spawn_local};

use crate::{
    components::{
        find::FindBar,
        icon::{Icon, IconName},
        picture::{PictureSession, picture_view},
        question::QuestionCardView,
    },
    ipc,
    logic::{
        clock::{Day, day_number, work_label},
        output_tail::tail,
        pictures::{Attached, Picture},
        prefs::view as view_prefs,
        reducer::{QuestionCard, Step, SubagentView, ToolExit, ToolLine, ToolState, TurnView},
        speech::Reader,
        transcript::{Ending, FinalMessage, paragraphs, reasoning_label},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub label: String,
    pub iso: String,
    pub day: Option<i64>,
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn now_ms() -> u64 {
    js_sys::Date::now().max(0.0) as u64
}

#[allow(clippy::cast_possible_truncation)]
pub fn offset_minutes() -> i64 {
    js_sys::Date::new_0().get_timezone_offset() as i64
}

pub fn now_secs() -> i64 {
    (now_ms() / 1_000).cast_signed()
}

impl Stamp {
    pub fn now() -> Self {
        Self::at(Some(now_secs()))
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn at(secs: Option<i64>) -> Self {
        let Some(secs) = secs else {
            return Self {
                label: String::new(),
                iso: String::new(),
                day: None,
            };
        };
        let date = js_sys::Date::new(&(secs as f64 * 1_000.0).into());
        Self {
            label: format!("{:02}:{:02}", date.get_hours(), date.get_minutes()),
            iso: date.to_iso_string().as_string().unwrap_or_default(),
            day: Some(day_number(secs, offset_minutes())),
        }
    }

    fn heading(&self, sender: &str) -> String {
        if self.label.is_empty() {
            sender.to_owned()
        } else {
            format!("{sender}, {}", self.label)
        }
    }

    fn time(&self) -> Option<AnyView> {
        let day = self.day?;
        let full = format!("{} {}", Day::from_number(day).label(), self.label);
        Some(
            view! { <time datetime=self.iso.clone() title=full>{self.label.clone()}</time> }
                .into_any(),
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct AssistantState {
    pub view: TurnView,
    pub final_message: Option<FinalMessage>,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub reveal: bool,
}

impl AssistantState {
    pub fn started_now() -> Self {
        Self {
            started_ms: Some(now_ms()),
            ..Self::default()
        }
    }

    pub fn live(&self) -> bool {
        self.final_message.is_none() && self.ended_ms.is_none()
    }

    fn work_label(&self, now: u64) -> Option<String> {
        let live = self.live();
        let end = if live { Some(now) } else { self.ended_ms };
        let elapsed = self
            .started_ms
            .zip(end)
            .map(|(start, end)| end.saturating_sub(start) / 1_000);
        work_label(
            live,
            elapsed,
            self.view.tool_count(),
            self.view.changed_files(),
        )
    }

    fn joined(&self, steps: &[Step]) -> String {
        steps
            .iter()
            .filter_map(|step| match step {
                Step::Text(index) => self.view.text_at(*index),
                Step::Reasoning(_) | Step::Tool(_) => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn work_and_answer(&self) -> (String, String) {
        let (work, answer) = self.view.split_steps(!self.live());
        (self.joined(&work), self.joined(&answer))
    }
}

#[derive(Clone)]
pub enum Entry {
    User {
        id: u64,
        stamp: Stamp,
        text: String,
        attachments: Vec<Attached>,
        queued: bool,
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
    pub fn id(&self) -> u64 {
        match self {
            Self::User { id, .. } | Self::Assistant { id, .. } | Self::Notice { id, .. } => *id,
        }
    }

    fn stamp(&self) -> &Stamp {
        match self {
            Self::User { stamp, .. }
            | Self::Assistant { stamp, .. }
            | Self::Notice { stamp, .. } => stamp,
        }
    }

    fn track(&self) {
        if let Self::Assistant { state, .. } = self {
            state.track();
        }
    }
}

const FOLLOW_THRESHOLD_PX: i32 = 32;
const MESSAGE_ABOVE_PX: f64 = 8.0;
const MESSAGE_BELOW_PX: f64 = 40.0;

fn dated(entries: &[Entry], today: i64) -> Vec<(Entry, Option<String>)> {
    let mut shown = today;
    entries
        .iter()
        .map(|entry| {
            let day = entry.stamp().day.filter(|day| *day != shown);
            if let Some(day) = day {
                shown = day;
            }
            (entry.clone(), day.map(|day| Day::from_number(day).label()))
        })
        .collect()
}

pub fn transcript(title: &str, entries: &[Entry]) -> String {
    let mut out = format!("# {title}\n");
    for entry in entries {
        let (sender, text) = match entry {
            Entry::User { text, .. } => ("You", text.clone()),
            Entry::Assistant { state, .. } => (
                "Barry",
                state.with_untracked(|current| current.view.answer_text()),
            ),
            Entry::Notice { text, .. } => ("Note", text.clone()),
        };
        if !text.trim().is_empty() {
            out.extend(["\n## ", sender, "\n\n", text.trim(), "\n"]);
        }
    }
    out
}

pub fn jump_message(entries: RwSignal<Vec<Entry>>, forward: bool) {
    let page = document();
    let Some(log) = page.get_element_by_id("conversation") else {
        return;
    };
    let top = log.get_bounding_client_rect().top();
    let mut target = None;
    entries.with_untracked(|list| {
        for entry in list {
            let Entry::User { id, .. } = entry else {
                continue;
            };
            let Some(element) = page.get_element_by_id(&format!("message-{id}")) else {
                continue;
            };
            let distance = element.get_bounding_client_rect().top() - top;
            if forward && distance > MESSAGE_BELOW_PX {
                target = Some(element);
                return;
            }
            if !forward && distance < MESSAGE_ABOVE_PX {
                target = Some(element);
            }
        }
    });
    match target {
        Some(element) => element.scroll_into_view(),
        None if forward => log.set_scroll_top(log.scroll_height()),
        None => log.set_scroll_top(0),
    }
}

fn selected_text() -> Option<String> {
    let text = window().get_selection().ok()??.to_string().as_string()?;
    (!text.trim().is_empty()).then_some(text)
}

fn quoted(text: &str) -> String {
    let lines: Vec<String> = text
        .trim()
        .lines()
        .map(|line| format!("> {line}").trim_end().to_owned())
        .collect();
    format!("{}\n\n", lines.join("\n"))
}

#[derive(Clone, Copy)]
struct Actions {
    retry: Callback<()>,
    edit: Callback<String>,
    quote: Callback<String>,
    branch: Callback<(u64, bool)>,
    reader: Reader,
    clock: RwSignal<u64>,
}

#[component]
pub fn Conversation(
    entries: RwSignal<Vec<Entry>>,
    session: RwSignal<Option<String>>,
    title: Signal<String>,
    retry: Callback<()>,
    on_edit: Callback<String>,
    on_quote: Callback<String>,
    on_branch: Callback<(u64, bool)>,
    reader: Reader,
    find_open: RwSignal<bool>,
    generating: Signal<bool>,
) -> impl IntoView {
    provide_context(PictureSession(session));
    let clock = RwSignal::new(now_ms());
    let ticking = set_interval_with_handle(
        move || {
            if generating.get_untracked() {
                clock.set(now_ms());
            }
        },
        std::time::Duration::from_secs(1),
    )
    .ok();
    on_cleanup(move || {
        if let Some(ticking) = ticking {
            ticking.clear();
        }
    });
    let actions = Actions {
        retry,
        edit: on_edit,
        quote: on_quote,
        branch: on_branch,
        reader,
        clock,
    };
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
        <FindBar entries=entries open=find_open />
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
                <For
                    each=move || entries.with(|list| dated(list, day_number(now_secs(), offset_minutes())))
                    key=|(entry, _)| entry.id()
                    let((entry, day))
                >
                    <li>
                        {day.map(|day| view! { <p class="day-divider">{day}</p> })}
                        {render_entry(entry, session, actions)}
                    </li>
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

fn render_entry(entry: Entry, session: RwSignal<Option<String>>, actions: Actions) -> AnyView {
    match entry {
        Entry::User {
            id,
            stamp,
            text,
            attachments,
            queued,
        } => {
            let has_attachments = !attachments.is_empty();
            let source = StoredValue::new(text.clone());
            view! {
            <article
                class="message message-user"
                id=format!("message-{id}")
                aria-labelledby=format!("message-{id}-heading")
            >
                <h3 class="visually-hidden" id=format!("message-{id}-heading")>
                    {if queued {
                        format!("{}, queued message, read by Barry", stamp.heading("You"))
                    } else {
                        stamp.heading("You")
                    }}
                </h3>
                <p class="message-meta" aria-hidden="true">
                    <span class="sender">"You"</span>
                    {stamp.time()}
                    {queued.then(|| view! { <span class="message-read">"Queued · Read"</span> })}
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
                            .map(|attached| match &attached.picture {
                                Some(picture) => view! {
                                    <li class="attachment-picture">{picture_view(picture, &attached.name)}</li>
                                }.into_any(),
                                None => view! {
                                    <li class="attachment-chip">
                                        <Icon name=IconName::File />
                                        <span>{attached.name.clone()}</span>
                                    </li>
                                }.into_any(),
                            })
                            .collect_view()}
                    </ul>
                </Show>
                <div class="message-actions message-actions-quiet">
                    <button type="button" class="button button-quiet"
                        on:click=move |_| copy_text(source.get_value())>"Copy"</button>
                    <button type="button" class="button button-quiet"
                        title="Put this message back in the message box"
                        on:click=move |_| actions.edit.run(source.get_value())>"Edit and resend"</button>
                    <button type="button" class="button button-quiet"
                        title="Open a copy that stops before this message, with this text in the message box"
                        on:click=move |_| actions.branch.run((id, false))>"Branch from here"</button>
                </div>
            </article>
            }
            .into_any()
        }
        Entry::Assistant { id, stamp, state } => {
            assistant_article(id, &stamp, state, session, actions)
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
    stamp: &Stamp,
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    actions: Actions,
) -> AnyView {
    let busy = move || state.with(|current| current.final_message.is_none());
    view! {
        <article
            class="message message-assistant"
            id=format!("message-{id}")
            aria-labelledby=format!("message-{id}-heading")
            aria-busy=move || if busy() { "true" } else { "false" }
        >
            <h3 class="visually-hidden" id=format!("message-{id}-heading")>
                {stamp.heading("Barry")}
            </h3>
            <p class="message-meta" aria-hidden="true">
                <Icon name=IconName::LogoMark />
                <span class="sender">"Barry"</span>
                {stamp.time()}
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
            {work_section(state, session, actions.clock)}
            {question_section(state, session)}
            <Show when=move || busy()>
                {move || approval_section(state, session)}
            </Show>
            {move || state.with(|current| current.view.switched().map(|note| view! { <p class="settings-note">{note.to_owned()}</p> }))}
            {move || state.with(final_ending)}
            {move || message_actions(id, state, actions)}
        </article>
    }
    .into_any()
}

fn message_actions(id: u64, state: RwSignal<AssistantState>, actions: Actions) -> Option<AnyView> {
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
    let answer = StoredValue::new(state.with(|current| current.work_and_answer().1));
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
                            <button
                                type="button"
                                class="button button-quiet"
                                title="Quote the selected text, or the whole answer"
                                on:mousedown=move |event| event.prevent_default()
                                on:click=move |_| {
                                    let source = selected_text().unwrap_or_else(|| text.get_value());
                                    actions.quote.run(quoted(&source));
                                }
                            >
                                "Quote"
                            </button>
                            <button
                                type="button"
                                class="button button-quiet"
                                aria-pressed=move || actions.reader.reading(id).to_string()
                                on:click=move |_| actions.reader.toggle(id, &answer.get_value())
                            >
                                {move || if actions.reader.reading(id) { "Stop reading" } else { "Read aloud" }}
                            </button>
                            <button
                                type="button"
                                class="button button-quiet"
                                title="Open a copy that ends with this answer"
                                on:click=move |_| actions.branch.run((id, true))
                            >
                                "Branch from here"
                            </button>
                            <p class="message-read-problem" role="status">
                                {move || actions.reader.problem(id)}
                            </p>
                        }
                    })}
                {failed
                    .then(|| {
                        view! {
                            <button
                                type="button"
                                class="button button-quiet"
                                on:click=move |_| actions.retry.run(())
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

fn work_section(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    clock: RwSignal<u64>,
) -> AnyView {
    let prefs = view_prefs();
    let steps = Memo::new(move |_| state.with(|current| current.view.split_steps(!current.live())));
    let live = Memo::new(move |_| state.with(AssistantState::live));
    let label = Memo::new(move |_| {
        let now = if live.get() { clock.get() } else { 0 };
        state.with(|current| current.work_label(now))
    });
    let media = Memo::new(move |_| state.with(|current| current.view.media()));
    let made = Memo::new(move |_| state.with(|current| current.view.made_pictures()));
    let waiting = Memo::new(move |_| state.with(|current| current.view.needs_reply()));
    let reveal = Memo::new(move |_| state.with(|current| current.reveal));
    let keep_open = Memo::new(move |_| prefs.with(|prefs| prefs.keep_work_open));
    let choice = RwSignal::new(None::<bool>);
    Effect::new(move |previous: Option<(bool, bool)>| {
        let current = (keep_open.get(), reveal.get());
        if previous.is_some_and(|previous| previous != current) {
            choice.set(None);
        }
        current
    });
    let open = Memo::new(move |_| {
        waiting.get()
            || choice
                .get()
                .unwrap_or_else(|| live.get() || reveal.get() || keep_open.get())
    });
    view! {
        <Show
            when=move || steps.with(|(work, _)| !work.is_empty())
            fallback=move || label.get().map(|label| view! { <p class="work-time">{label}</p> })
        >
            <details class="work" prop:open=move || open.get()>
                <summary on:click=move |event| {
                    event.prevent_default();
                    choice.set(Some(!open.get_untracked()));
                }>
                    <Icon name=IconName::ChevronDown />
                    <span>{move || label.get().unwrap_or_else(|| "Steps".to_owned())}</span>
                </summary>
                <Show when=move || open.get()>
                    <div class="message-body work-steps">
                        <For each=move || steps.with(|(work, _)| work.clone()) key=step_key let:step>
                            {render_step(state, session, step)}
                        </For>
                    </div>
                </Show>
            </details>
        </Show>
        <For each=move || media.get() key=|media| media.src.clone() let:item>
            {media_player(&item)}
        </For>
        <For each=move || made.get().into_iter().enumerate() key=|(index, _)| *index let:item>
            {picture_view(&item.1, "Generated image")}
        </For>
        <Show when=move || steps.with(|(_, answer)| !answer.is_empty())>
            <div class="message-body">
                <For each=move || steps.with(|(_, answer)| answer.clone()) key=step_key let:step>
                    {render_step(state, session, step)}
                </For>
            </div>
        </Show>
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
    let stdout = tool_field(state, key, |line| tail(&line.stdout, 500));
    let stderr = tool_field(state, key, |line| tail(&line.stderr, 500));
    let exit = tool_field(state, key, |line| line.exit);
    let pictures = tool_field(state, key, shown_pictures);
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
            {move || { let text = stdout.get().unwrap_or_default(); (!text.is_empty()).then(|| view! { <ToolOutput text=text stderr=false /> }) }}
            {move || { let text = stderr.get().unwrap_or_default(); (!text.is_empty()).then(|| view! { <ToolOutput text=text stderr=true /> }) }}
            {move || exit.get().flatten().map(|exit| view! { <p class="tool-exit">{exit_label(exit)}</p> })}
        </details>
        {move || tool_pictures(&pictures.get().unwrap_or_default(), &name.get_untracked().unwrap_or_default())}
    }.into_any()
}

fn shown_pictures(line: &ToolLine) -> Vec<Picture> {
    if line.name == "generate_image" {
        Vec::new()
    } else {
        line.pictures.clone()
    }
}

fn tool_pictures(pictures: &[Picture], tool: &str) -> AnyView {
    pictures
        .iter()
        .map(|picture| picture_view(picture, &format!("Picture from {tool}")))
        .collect_view()
        .into_any()
}

fn tool_line(line: &ToolLine) -> AnyView {
    let class = match line.state {
        ToolState::Running => "tool-line running",
        ToolState::Ok => "tool-line ok",
        ToolState::Denied => "tool-line denied",
        ToolState::Failed => "tool-line failed",
    };
    view! {
        {line.preview.media.as_ref().map(media_player)}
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
            {(!line.stdout.is_empty())
                .then(|| view! { <ToolOutput text=tail(&line.stdout, 500) stderr=false /> })}
            {(!line.stderr.is_empty())
                .then(|| view! { <ToolOutput text=tail(&line.stderr, 500) stderr=true /> })}
            {line.exit.map(|exit| view! { <p class="tool-exit">{exit_label(exit)}</p> })}
        </details>
        {tool_pictures(&line.pictures, &line.name)}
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
) -> impl Fn(ToolDecision, Vec<usize>) + Copy + Send + Sync + 'static {
    let call_id = StoredValue::new(call_id);
    move |decision: ToolDecision, declined: Vec<usize>| {
        let call_id = call_id.get_value();
        let _ = state.try_update(|current| current.view.resolve(&call_id, decision));
        let session_id = session.get_untracked();
        spawn_local(async move {
            if let Some(session_id) = session_id {
                let _ = ipc::tool_decide(&session_id, &call_id, decision, &declined).await;
            }
        });
    }
}

fn approval_parts(parts: &[String], declined: RwSignal<Vec<usize>>) -> AnyView {
    let rows = parts
        .iter()
        .enumerate()
        .map(|(part, diff)| {
            let kept = move || declined.with(|parts| !parts.contains(&part));
            view! {
                <li class="approval-part" class:approval-part-declined=move || !kept()>
                    <label>
                        <input
                            type="checkbox"
                            prop:checked=kept
                            on:change=move |event| {
                                let keep = event_target_checked(&event);
                                declined.update(|parts| {
                                    parts.retain(|known| *known != part);
                                    if !keep {
                                        parts.push(part);
                                    }
                                });
                            }
                        />
                        <span>{format!("Change {}", part + 1)}</span>
                    </label>
                    <pre class="approval-diff">{diff.clone()}</pre>
                </li>
            }
        })
        .collect_view();
    view! {
        <p class="approval-note">"Clear the changes you do not want. Barry is told which ones you left out."</p>
        <ul class="approval-parts">{rows}</ul>
    }
    .into_any()
}

pub(crate) fn approval_card(
    state: RwSignal<AssistantState>,
    session: RwSignal<Option<String>>,
    card: &crate::logic::reducer::ApprovalCard,
) -> AnyView {
    let choose = decide(state, session, card.call_id.clone());
    let total = card.parts.len();
    let declined = RwSignal::new(Vec::<usize>::new());
    let allow = move || {
        let parts = declined.get_untracked();
        if total == 0 || parts.len() < total {
            choose(ToolDecision::Allow, parts);
        }
    };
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
                    allow();
                }
                "n" | "Escape" => {
                    event.prevent_default();
                    choose(ToolDecision::Deny, Vec::new());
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
                .filter(|_| total == 0)
                .map(|diff| view! { <pre class="approval-diff">{diff}</pre> })}
            {(total > 0).then(|| approval_parts(&card.parts, declined))}
            {card
                .preview
                .note
                .clone()
                .map(|note| view! { <p class="approval-note">{note}</p> })}
            <div class="approval-actions">
                <button
                    type="button"
                    class="button"
                    on:click=move |_| allow()
                    disabled=move || { total > 0 && declined.with(Vec::len) == total }
                >
                    {move || match total - declined.with(Vec::len) {
                        kept if kept < total => format!("Allow {kept} of {total}"),
                        _ => "Allow".to_owned(),
                    }}
                </button>
                <Show when=move || shell>
                    <button
                        type="button"
                        class="button button-quiet"
                        on:click=move |_| choose(ToolDecision::AllowSession, Vec::new())
                    >
                        "Allow for this session"
                    </button>
                </Show>
                <button
                    type="button"
                    class="button button-quiet"
                    on:click=move |_| choose(ToolDecision::Deny, Vec::new())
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
