use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    logic::session_title::title_for,
    router::{Route, navigate},
};

fn save(
    id: String,
    title: String,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    editing: RwSignal<bool>,
) {
    spawn_local(async move {
        match ipc::session_rename(&id, &title).await {
            Ok(list) => {
                sessions.set(list);
                editing.set(false);
            }
            Err(error) => {
                leptos::logging::warn!("session could not be renamed: {}", error.message);
            }
        }
    });
}

#[component]
fn SessionRow(
    id: String,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    route: RwSignal<Route>,
) -> impl IntoView {
    let id = StoredValue::new(id);
    let title = Memo::new(move |_| {
        sessions
            .with(|list| title_for(list, &id.get_value()))
            .unwrap_or_default()
    });
    let editing = RwSignal::new(false);
    let confirm_delete = RwSignal::new(false);
    let draft = RwSignal::new(String::new());
    view! {
        <li class="session-item">
            <Show
                when=move || editing.get()
                fallback=move || view! {
                    <button
                        type="button"
                        class="session-row"
                        class:active=move || matches!(route.get(), Route::Conversation(ref current) if *current == id.get_value())
                        on:click=move |_| navigate(route, Route::Conversation(id.get_value()))
                    >
                        <span class="session-title">{move || title.get()}</span>
                    </button>
                    <button
                        type="button"
                        class="session-rename-open"
                        aria-label=move || format!("Rename session {}", title.get())
                        on:click=move |_| {
                            draft.set(title.get_untracked());
                            editing.set(true);
                        }
                    >
                        "Rename"
                    </button>
                    <button
                        type="button"
                        class="session-remove"
                        aria-label=move || format!("{} session {}", if confirm_delete.get() { "Confirm delete" } else { "Delete" }, title.get())
                        on:click=move |_| {
                            if !confirm_delete.get_untracked() {
                                confirm_delete.set(true);
                                return;
                            }
                            confirm_delete.set(false);
                            let remove = id.get_value();
                            spawn_local(async move {
                                match ipc::session_delete(&remove).await {
                                    Ok(list) => {
                                        sessions.set(list);
                                        if matches!(route.get_untracked(), Route::Conversation(ref current) if *current == remove) {
                                            navigate(route, Route::Root);
                                        }
                                    }
                                    Err(error) => {
                                        leptos::logging::warn!(
                                            "session could not be deleted: {}",
                                            error.message
                                        );
                                    }
                                }
                            });
                        }
                    >
                        {move || if confirm_delete.get() { "Delete?" } else { "x" }}
                    </button>
                    <Show when=move || confirm_delete.get()>
                        <button type="button" class="session-rename-open" on:click=move |_| confirm_delete.set(false)>
                            "Cancel"
                        </button>
                    </Show>
                }
            >
                <div class="session-rename">
                    <input
                        class="input"
                        type="text"
                        aria-label="Session name"
                        prop:value=move || draft.get()
                        on:input=move |event| draft.set(event_target_value(&event))
                        on:keydown=move |event| {
                            match event.key().as_str() {
                                "Enter" => save(id.get_value(), draft.get_untracked(), sessions, editing),
                                "Escape" => editing.set(false),
                                _ => {}
                            }
                        }
                    />
                    <button
                        type="button"
                        class="button"
                        on:click=move |_| save(id.get_value(), draft.get_untracked(), sessions, editing)
                    >
                        "Save"
                    </button>
                    <button
                        type="button"
                        class="button button-quiet"
                        on:click=move |_| editing.set(false)
                    >
                        "Cancel"
                    </button>
                </div>
            </Show>
        </li>
    }
}

#[component]
pub fn SessionRail(
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
) -> impl IntoView {
    let deleted = RwSignal::new(Vec::<ipc::SessionSummary>::new());
    let show_deleted = RwSignal::new(false);
    let refresh_deleted = move || {
        spawn_local(async move {
            match ipc::session_deleted_list().await {
                Ok(list) => {
                    deleted.set(list);
                    session_error.set(None);
                }
                Err(error) => session_error.set(Some(error.message)),
            }
        });
    };
    let new_session = move |_| {
        spawn_local(async move {
            match ipc::session_new(None).await {
                Ok(view) => navigate(route, Route::Conversation(view.id)),
                Err(error) => {
                    session_error.set(Some(error.message.clone()));
                    leptos::logging::warn!("session could not be created: {}", error.message);
                }
            }
        });
    };
    view! {
        <aside class="session-rail" aria-label="Sessions">
            <button
                type="button"
                class="button rail-new"
                aria-keyshortcuts="Control+N"
                title="New session (Ctrl+N)"
                on:click=new_session
            >
                "New session"
            </button>
            {move || session_error.get().map(|message| view! {
                <p class="session-error" role="alert">{message}</p>
            })}
            <ul class="session-list">
                <For each=move || sessions.get() key=|session| session.id.clone() let:session>
                    <SessionRow id=session.id sessions=sessions route=route />
                </For>
            </ul>
            <button type="button" class="button button-quiet" aria-expanded=move || show_deleted.get().to_string()
                on:click=move |_| {
                    let open = !show_deleted.get_untracked();
                    show_deleted.set(open);
                    if open { refresh_deleted(); }
                }>
                "Deleted sessions"
            </button>
            <Show when=move || show_deleted.get()>
                <div class="session-trash">
                    <p>"Deleted sessions are kept for 30 days."</p>
                    <button type="button" class="button button-quiet" on:click=move |_| refresh_deleted()>"Refresh"</button>
                    <Show when=move || !deleted.get().is_empty() fallback=|| view! { <p>"No deleted sessions."</p> }>
                        <ul>
                            <For each=move || deleted.get() key=|item| item.id.clone() let:item>
                                {let id = item.id.clone(); view! {
                                    <li>
                                        <span>{item.title}</span>
                                        <button type="button" class="button" on:click=move |_| {
                                            let id = id.clone();
                                            spawn_local(async move {
                                                match ipc::session_restore(&id).await {
                                                    Ok(list) => {
                                                        sessions.set(list);
                                                        deleted.update(|entries| entries.retain(|entry| entry.id != id));
                                                        session_error.set(None);
                                                        navigate(route, Route::Conversation(id));
                                                    }
                                                    Err(error) => session_error.set(Some(error.message)),
                                                }
                                            });
                                        }>"Restore"</button>
                                    </li>
                                }}
                            </For>
                        </ul>
                    </Show>
                </div>
            </Show>
        </aside>
    }
}
