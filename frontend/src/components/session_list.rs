use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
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
    session: ipc::SessionSummary,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    route: RwSignal<Route>,
) -> impl IntoView {
    let id = StoredValue::new(session.id);
    let title = StoredValue::new(session.title.clone());
    let editing = RwSignal::new(false);
    let draft = RwSignal::new(session.title);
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
                        <span class="session-title">{title.get_value()}</span>
                    </button>
                    <button
                        type="button"
                        class="session-rename-open"
                        aria-label=format!("Rename session {}", title.get_value())
                        on:click=move |_| {
                            draft.set(title.get_value());
                            editing.set(true);
                        }
                    >
                        "Rename"
                    </button>
                    <button
                        type="button"
                        class="session-remove"
                        aria-label=format!("Delete session {}", title.get_value())
                        on:click=move |_| {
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
                        "x"
                    </button>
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
) -> impl IntoView {
    let new_session = move |_| {
        spawn_local(async move {
            match ipc::session_new(None).await {
                Ok(view) => navigate(route, Route::Conversation(view.id)),
                Err(error) => {
                    leptos::logging::warn!("session could not be created: {}", error.message);
                }
            }
        });
    };
    view! {
        <aside class="session-rail" aria-label="Sessions">
            <button type="button" class="button rail-new" on:click=new_session>
                "New session"
            </button>
            <ul class="session-list">
                <For each=move || sessions.get() key=|session| session.id.clone() let:session>
                    <SessionRow session=session sessions=sessions route=route />
                </For>
            </ul>
        </aside>
    }
}
