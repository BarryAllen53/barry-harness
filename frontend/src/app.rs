#![allow(clippy::too_many_lines)]

use bh_types::{
    ContentBlock, StopReason,
    ipc::{Attachment, CloseReason, CompletedBlock, StreamFrame, ToolPreview, UiEvent},
};
use leptos::{ev, html::Textarea, prelude::*, task::spawn_local};

use crate::{
    components::{
        announcer::{Announcements, AnnouncerRegion},
        catalog::Catalog,
        composer::Composer,
        conversation::{AssistantState, Conversation as ConversationView, Entry, Stamp},
        icon::{Icon, IconName},
        marketplace::{CatalogScreen, Kind as MarketplaceKind},
        projects::ProjectsView,
        session_list::SessionRail,
        settings::{SettingsView, apply_font_scale},
        status_bar::StatusBar,
        tasks_panel::TasksPanel,
        theme::ThemePicker,
        todo_panel::TodoPanel,
        toolbar::{ComposerToolbar, ProjectBar},
    },
    ipc,
    logic::{announcer::Urgency, transcript::FinalMessage},
    router::{self, Route, navigate},
};

#[derive(Clone, Copy)]
struct Chat {
    entries: RwSignal<Vec<Entry>>,
    generating: RwSignal<bool>,
    next_id: StoredValue<u64>,
    turn: StoredValue<u64>,
    loading: RwSignal<bool>,
    usage: RwSignal<Option<bh_types::ipc::RequestUsage>>,
    last: StoredValue<Option<(String, Vec<Attachment>)>>,
    announcements: Announcements,
}

impl Chat {
    fn allocate_id(self) -> u64 {
        self.next_id.update_value(|id| *id += 1);
        self.next_id.get_value()
    }

    fn send(self, session: Option<String>, text: String, attachments: Vec<Attachment>) -> bool {
        if self.generating.get_untracked() || self.loading.get_untracked() {
            return false;
        }
        let Some(session) = session else {
            return false;
        };
        let state = RwSignal::new(AssistantState::default());
        let user = Entry::User {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            text: text.clone(),
        };
        let assistant = Entry::Assistant {
            id: self.allocate_id(),
            stamp: Stamp::now(),
            state,
        };
        self.last
            .set_value(Some((text.clone(), attachments.clone())));
        self.entries
            .update(|entries| entries.extend([user, assistant]));
        self.usage.set(None);
        self.turn.update_value(|turn| *turn += 1);
        let turn = self.turn.get_value();
        self.generating.set(true);
        self.announcements
            .say("Generating response", Urgency::Lifecycle);
        spawn_local(async move {
            let result = ipc::send_prompt(session, text, attachments, move |frame| {
                self.apply(state, frame, turn);
            })
            .await;
            if let Err(error) = result {
                let closed = state
                    .try_update(|current| current.view.fail(error))
                    .unwrap_or(false);
                if closed {
                    self.finish(state, turn);
                }
            }
        });
        true
    }

    fn apply(self, state: RwSignal<AssistantState>, frame: StreamFrame, turn: u64) {
        let now = js_sys::Date::now();
        let applied = state.try_update(|current| {
            let applied = current.view.apply(frame);
            if applied.reasoning_progressed && current.reasoning_started_at.is_none() {
                current.reasoning_started_at = Some(now);
            }
            if applied.reasoning_finished {
                current.reasoning_elapsed_ms = current
                    .reasoning_started_at
                    .map(|started| elapsed_ms(started, now));
            }
            (applied.closed, current.view.usage())
        });
        let (closed, usage) = applied.unwrap_or((false, None));
        if self.turn.get_value() == turn {
            self.usage.set(usage);
        }
        if closed {
            self.finish(state, turn);
        }
    }

    fn finish(self, state: RwSignal<AssistantState>, turn: u64) {
        let message = state
            .try_update(|current| {
                current.final_message = FinalMessage::assemble(&current.view);
                current.final_message.clone()
            })
            .flatten();
        if self.turn.get_value() != turn {
            return;
        }
        self.generating.set(false);
        if let Some(message) = message {
            let text = message.announcement();
            let announcements = self.announcements;
            request_animation_frame(move || announcements.say(text, Urgency::Terminal));
        }
    }

    fn leave(self) {
        self.loading.set(true);
        self.turn.update_value(|turn| *turn += 1);
        self.entries.set(Vec::new());
        self.generating.set(false);
    }

    fn stop(self, session: String) {
        if !self.generating.get_untracked() {
            return;
        }
        let announcements = self.announcements;
        spawn_local(async move {
            if let Err(error) = ipc::cancel_turn(session).await {
                announcements.say(format!("Error: {}", error.message), Urgency::Terminal);
            }
        });
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn elapsed_ms(started: f64, now: f64) -> u64 {
    (now - started).max(0.0) as u64
}

fn hydrate(chat: Chat, messages: &[ipc::StoredMessage]) {
    let mut entries: Vec<Entry> = Vec::with_capacity(messages.len());
    let mut states: Vec<RwSignal<AssistantState>> = Vec::new();
    let mut owners: Vec<(String, RwSignal<AssistantState>)> = Vec::new();
    for message in messages {
        let id = chat.allocate_id();
        if message.role == "assistant" {
            let state = RwSignal::new(AssistantState::default());
            let mut events = Vec::new();
            match &message.blocks {
                Some(blocks) => {
                    for (index, block) in blocks.iter().enumerate() {
                        if let Some(completed) = completed_of(block) {
                            events.push(UiEvent::BlockDone {
                                index: u32::try_from(index).unwrap_or(0),
                                block: completed,
                            });
                        }
                    }
                }
                None if !message.text.is_empty() => events.push(UiEvent::BlockDone {
                    index: 0,
                    block: CompletedBlock::Text {
                        text: message.text.clone(),
                    },
                }),
                None => {}
            }
            if !events.is_empty() {
                let _ = state.try_update(|current| {
                    current.view.apply(StreamFrame::Batch { events });
                });
            }
            for block in message.blocks.iter().flatten() {
                if let ContentBlock::ToolUse(call) = block {
                    owners.push((call.call_id.as_str().to_owned(), state));
                }
            }
            states.push(state);
            entries.push(Entry::Assistant {
                id,
                stamp: Stamp::now(),
                state,
            });
        } else {
            if let Some(parsed) = crate::logic::tool_text::results(&message.text) {
                let mut attached = false;
                for entry in parsed {
                    let Some(position) = owners
                        .iter()
                        .rposition(|(call_id, _)| *call_id == entry.call_id)
                    else {
                        continue;
                    };
                    let (_, owner) = owners.remove(position);
                    attached = true;
                    let completed = CompletedBlock::ToolResult {
                        call_id: entry.call_id,
                        name: String::new(),
                        ok: entry.ok,
                        preview: ToolPreview {
                            title: "Tool result".to_owned(),
                            note: Some(entry.content),
                            ..ToolPreview::default()
                        },
                    };
                    let _ = owner.try_update(|current| {
                        current.view.apply(StreamFrame::Batch {
                            events: vec![UiEvent::BlockDone {
                                index: 0,
                                block: completed,
                            }],
                        });
                    });
                }
                if attached {
                    continue;
                }
            }
            for block in message.blocks.iter().flatten() {
                let ContentBlock::ToolResult(result) = block else {
                    continue;
                };
                let Some(position) = owners
                    .iter()
                    .position(|(call_id, _)| call_id == result.call_id.as_str())
                else {
                    continue;
                };
                let (_, owner) = owners.remove(position);
                let Some(completed) = completed_of(block) else {
                    continue;
                };
                let _ = owner.try_update(|current| {
                    current.view.apply(StreamFrame::Batch {
                        events: vec![UiEvent::BlockDone {
                            index: 0,
                            block: completed,
                        }],
                    });
                });
            }
            if message.text.trim().is_empty() {
                continue;
            }
            entries.push(Entry::User {
                id,
                stamp: Stamp::now(),
                text: message.text.clone(),
            });
        }
    }
    for state in states {
        let _ = state.try_update(|current| {
            current.view.apply(StreamFrame::Closed {
                reason: CloseReason::Completed {
                    stop_reason: StopReason::EndTurn,
                },
            });
            current.final_message = FinalMessage::assemble(&current.view);
        });
    }
    chat.entries.set(entries);
}

fn completed_of(block: &ContentBlock) -> Option<CompletedBlock> {
    match block {
        ContentBlock::Text(text) => Some(CompletedBlock::Text {
            text: text.text.clone(),
        }),
        ContentBlock::Reasoning(reasoning) => Some(CompletedBlock::Reasoning {
            summary: reasoning.summary.clone().unwrap_or_default(),
        }),
        ContentBlock::ToolUse(call) => Some(CompletedBlock::ToolUse {
            call_id: call.call_id.as_str().to_owned(),
            name: call.name.clone(),
            input: call.arguments.as_str().to_owned(),
        }),
        ContentBlock::ToolResult(result) => Some(CompletedBlock::ToolResult {
            call_id: result.call_id.as_str().to_owned(),
            name: String::new(),
            ok: !result.is_error,
            preview: ToolPreview {
                title: "Tool result".to_owned(),
                note: Some(tool_result_text(result)),
                ..ToolPreview::default()
            },
        }),
        ContentBlock::Image(_) => None,
    }
}

fn tool_result_text(result: &bh_types::ToolResultBlock) -> String {
    result
        .content
        .iter()
        .map(|part| match part {
            bh_types::ToolResultPart::Text { text } => text.as_str(),
            bh_types::ToolResultPart::Image(_) => "[image]",
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[component]
pub fn App() -> impl IntoView {
    let route = RwSignal::new(router::parse(&router::current_path()));
    router::listen(route);
    let chat = Chat {
        entries: RwSignal::new(Vec::new()),
        generating: RwSignal::new(false),
        next_id: StoredValue::new(0),
        turn: StoredValue::new(0),
        loading: RwSignal::new(false),
        usage: RwSignal::new(None),
        last: StoredValue::new(None),
        announcements: Announcements::default(),
    };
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
    let session_project = RwSignal::new(None::<String>);
    let missing = RwSignal::new(None::<String>);
    let todos = RwSignal::new(Vec::<ipc::TodoItem>::new());
    let tasks = RwSignal::new(Vec::<ipc::TaskView>::new());
    let draft = RwSignal::new(String::new());
    let files = RwSignal::new(Vec::<bh_types::ipc::Attachment>::new());
    let drafts = StoredValue::new(std::collections::HashMap::<String, String>::new());
    let retry = Callback::new(move |()| {
        if let Some((text, files)) = chat.last.get_value() {
            let _ = chat.send(active.get_untracked(), text, files);
        }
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
    let rail = RwSignal::new(true);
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
    catalog.reload();
    catalog.follow_changes();
    let refresh_sessions = move || {
        spawn_local(async move {
            match ipc::session_list().await {
                Ok(list) => {
                    sessions.set(list);
                    session_error.set(None);
                }
                Err(error) => {
                    session_error.set(Some(error.message.clone()));
                    leptos::logging::warn!("sessions could not be listed: {}", error.message);
                }
            }
        });
    };
    refresh_sessions();
    let loads = StoredValue::new(0_u64);
    let list_loads = StoredValue::new(0_u64);
    Effect::new(move |_| {
        if !chat.generating.get() {
            let session = active.get();
            list_loads.update_value(|load| *load += 1);
            let load = list_loads.get_value();
            spawn_local(async move {
                if let Some(session) = session {
                    if let Ok(list) = ipc::todos_list(&session).await
                        && list_loads.try_get_value() == Some(load)
                    {
                        todos.set(list);
                    }
                    if let Ok(list) = ipc::tasks_list(&session).await
                        && list_loads.try_get_value() == Some(load)
                    {
                        tasks.set(list);
                    }
                }
            });
        }
    });
    Effect::new(move || match route.get() {
        Route::Root => {
            spawn_local(async move {
                let open = match ipc::session_list().await {
                    Ok(list) if !list.is_empty() => Some(list[0].id.clone()),
                    Ok(_) => match ipc::session_new(None).await {
                        Ok(view) => Some(view.id),
                        Err(error) => {
                            leptos::logging::warn!(
                                "session could not be created: {}",
                                error.message
                            );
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
            let known = previous.as_deref() == Some(id.as_str());
            active.set(Some(id.clone()));
            if !known {
                if let Some(previous) = previous {
                    chat.stop(previous);
                }
                chat.leave();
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
                            hydrate(chat, &view.messages);
                        }
                        Err(error) => {
                            leptos::logging::warn!(
                                "conversation could not be loaded: {}",
                                error.message
                            );
                            missing.set(Some(error.message));
                        }
                    }
                });
            }
        }
        Route::Projects | Route::Skills | Route::Plugins | Route::Mcps | Route::Settings => {}
    });
    Effect::new(move || {
        chat.generating.track();
        refresh_sessions();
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
    let input = NodeRef::<Textarea>::new();
    let focus_input = move || {
        if let Some(element) = input.get_untracked()
            && let Err(error) = element.focus()
        {
            leptos::logging::warn!("could not focus the message box: {error:?}");
        }
    };
    let stop = move || {
        if let Some(session) = active.get_untracked() {
            chat.stop(session);
        }
        focus_input();
    };
    let open_settings = move || {
        navigate(route, Route::Settings);
    };
    StoredValue::new_local(ipc::listen_menu(move |action| match action.as_str() {
        "settings" => open_settings(),
        "new_chat" => {
            spawn_local(async move {
                match ipc::session_new(None).await {
                    Ok(view) => {
                        navigate(route, Route::Conversation(view.id));
                        refresh_sessions();
                    }
                    Err(error) => {
                        leptos::logging::warn!("session could not be created: {}", error.message);
                    }
                }
            });
            focus_input();
        }
        "about" => chat.announcements.say(
            concat!("Barry Harness, version ", env!("CARGO_PKG_VERSION")),
            Urgency::Terminal,
        ),
        other => leptos::logging::warn!("unknown menu action: {other}"),
    }));
    let close_settings = Callback::new(move |()| {
        navigate(route, router::chat_route(active.get_untracked()));
        focus_input();
    });
    let shortcut = window_event_listener(ev::keydown, move |event| {
        if event.ctrl_key() && !event.alt_key() && event.key() == "." {
            event.prevent_default();
            stop();
            return;
        }
        if event.ctrl_key() && !event.alt_key() && event.key() == "," {
            event.prevent_default();
            if matches!(route.get_untracked(), Route::Settings) {
                close_settings.run(());
            } else {
                open_settings();
            }
            return;
        }
        if event.key() == "Escape"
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
        <div class="app-shell" class:rail-hidden=move || !rail.get()>
            <SessionRail sessions=sessions route=route session_error=session_error />
            <div class="app-main">
                {move || settings_error.get().map(|message| view! { <p class="settings-message" role="alert">{message}</p> })}
                <header class="app-header">
                    <div class="brand">
                        <button
                            type="button"
                            class="button button-quiet rail-toggle"
                            aria-pressed=move || rail.get().to_string()
                            aria-label="Show or hide the session list"
                            on:click=move |_| rail.update(|open| *open = !*open)
                        >
                            <span>"Sessions"</span>
                        </button>
                        <Icon name=IconName::LogoMark />
                        <span class="brand-name">"Barry Harness"</span>
                    </div>
                    <div class="header-actions">
                        <button
                            type="button"
                            class="button"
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
                        <main id="main" class="chat">
                            <h1 class="chat-title" tabindex="-1">
                                {session_title}
                            </h1>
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
                                    retry=retry
                                    generating=chat.generating.into()
                                />
                                <Composer
                                    generating=chat.generating.into()
                                    loading=chat.loading.into()
                                    input=input
                                    on_send=Callback::new(move |(text, attachments): (String, Vec<Attachment>)| -> bool {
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
                                    on_stop=Callback::new(move |()| stop())
                                    draft=draft
                                    files=files
                                    on_blocked=Callback::new(move |()| {
                                        chat.announcements.say(
                                            "Still generating. Press Control+Period to stop.",
                                            Urgency::Terminal,
                                        );
                                        focus_input();
                                    })
                                />
                                <ComposerToolbar
                                    settings=settings
                                    catalog=catalog
                                    on_open_settings=Callback::new(move |()| open_settings())
                                />
                                <StatusBar usage=chat.usage />
                                <TodoPanel todos=todos />
                                <TasksPanel tasks=tasks session=active />
                            </Show>
                        </main>
                        }
                    }
                    .into_any(),
                }}
                <AnnouncerRegion announcements=chat.announcements />
            </div>
        </div>
    }
}
