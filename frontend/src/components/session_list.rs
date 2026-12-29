use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    logic::session_title::title_for,
    router::{Route, navigate},
};

fn save(id: String, title: String, refresh: Callback<()>, editing: RwSignal<bool>) {
    spawn_local(async move {
        match ipc::session_rename(&id, &title).await {
            Ok(_) => {
                refresh.run(());
                editing.set(false);
            }
            Err(error) => {
                report_warn!("session could not be renamed: {}", error.message);
            }
        }
    });
}

#[component]
fn SessionRow(
    id: String,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    refresh: Callback<()>,
    route: RwSignal<Route>,
) -> impl IntoView {
    let id = StoredValue::new(id);
    let title = Memo::new(move |_| {
        sessions
            .with(|list| title_for(list, &id.get_value()))
            .unwrap_or_default()
    });
    let editing = RwSignal::new(false);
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
                        aria-label=move || format!("Delete session {}", title.get())
                        on:click=move |_| {
                            let remove = id.get_value();
                            spawn_local(async move {
                                match ipc::session_delete(&remove).await {
                                    Ok(_) => {
                                        refresh.run(());
                                        if matches!(route.get_untracked(), Route::Conversation(ref current) if *current == remove) {
                                            navigate(route, Route::Root);
                                        }
                                    }
                                    Err(error) => {
                                        report_warn!(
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
                                "Enter" => save(id.get_value(), draft.get_untracked(), refresh, editing),
                                "Escape" => editing.set(false),
                                _ => {}
                            }
                        }
                    />
                    <button
                        type="button"
                        class="button"
                        on:click=move |_| save(id.get_value(), draft.get_untracked(), refresh, editing)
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

fn refresh_deleted(
    deleted: RwSignal<Vec<ipc::SessionSummary>>,
    session_error: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match ipc::session_deleted_list().await {
            Ok(list) => {
                deleted.set(list);
                session_error.set(None);
            }
            Err(error) => session_error.set(Some(error.message)),
        }
    });
}

fn restore_session(
    id: String,
    refresh: Callback<()>,
    deleted: RwSignal<Vec<ipc::SessionSummary>>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match ipc::session_restore(&id).await {
            Ok(_) => {
                refresh.run(());
                deleted.update(|entries| entries.retain(|entry| entry.id != id));
                session_error.set(None);
                navigate(route, Route::Conversation(id));
            }
            Err(error) => session_error.set(Some(error.message)),
        }
    });
}

#[component]
fn DeletedSessions(
    deleted: RwSignal<Vec<ipc::SessionSummary>>,
    show_deleted: RwSignal<bool>,
    refresh: Callback<()>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    view! {
        <Show when=move || show_deleted.get()>
            <div class="session-trash">
                <p>"Deleted sessions are kept for 30 days."</p>
                <button type="button" class="button button-quiet" on:click=move |_| refresh_deleted(deleted, session_error)>"Refresh"</button>
                <Show when=move || !deleted.get().is_empty() fallback=|| view! { <p>"No deleted sessions."</p> }>
                    <ul>
                        <For each=move || deleted.get() key=|item| item.id.clone() let:item>
                            {let id = item.id.clone();let purge_id=id.clone(); view! {
                                <li>
                                    <span>{item.title}</span>
                                    <button type="button" class="button" on:click=move |_| {
                                        if !busy.get_untracked(){restore_session(id.clone(), refresh, deleted, route, session_error);}
                                    } disabled=move || busy.get()>"Restore"</button>
                                    <button type="button" class="button trash-delete" disabled=move || busy.get() on:click=move |_|{
                                        if busy.get_untracked(){return;}
                                        busy.set(true);
                                        let id=purge_id.clone();
                                        spawn_local(async move{
                                            let result=ipc::session_purge(&id).await;
                                            if busy.try_get_untracked().is_none(){return;}
                                            busy.set(false);
                                            match result{
                                                Ok(true)=>{deleted.update(|items|items.retain(|entry|entry.id!=id));session_error.set(None);},
                                                Ok(false)=>{},
                                                Err(error)=>{session_error.set(Some(error.message));}
                                            }
                                        });
                                    }>"Delete"</button>
                                </li>
                            }}
                        </For>
                    </ul>
                </Show>
            </div>
        </Show>
    }
}

#[component]
pub fn SessionRail(
    on_close: Callback<()>,
    sessions: RwSignal<Vec<ipc::SessionSummary>>,
    refresh: Callback<()>,
    route: RwSignal<Route>,
    session_error: RwSignal<Option<String>>,
    project: Signal<Option<String>>,
) -> impl IntoView {
    let deleted = RwSignal::new(Vec::<ipc::SessionSummary>::new());
    let show_deleted = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let filtered = Memo::new(move |_| {
        let needle = query.get().trim().to_lowercase();
        let project = project.get();
        sessions
            .get()
            .into_iter()
            .filter(|session| {
                session.project == project
                    && (needle.is_empty() || session.title.to_lowercase().contains(&needle))
            })
            .collect::<Vec<_>>()
    });
    let new_session = move |_| {
        spawn_local(async move {
            match ipc::session_new(None).await {
                Ok(view) => {
                    navigate(route, Route::Conversation(view.id));
                    refresh.run(());
                }
                Err(error) => {
                    session_error.set(Some(error.message.clone()));
                    report_warn!("session could not be created: {}", error.message);
                }
            }
        });
    };
    view! {
        <aside class="session-rail" aria-label="Sessions">
            <button type="button" class="button mobile-rail-close" on:click=move |_| on_close.run(())>"Close sessions"</button>
            <button
                type="button"
                class="button rail-new"
                aria-keyshortcuts="Control+N"
                title="New session (Ctrl+N)"
                on:click=new_session
            >
                "New session"
            </button>
            <input
                class="input session-search"
                type="search"
                placeholder="Search sessions"
                aria-label="Search sessions"
                prop:value=move || query.get()
                on:input=move |event| query.set(event_target_value(&event))
            />
            {move || (filtered.get().is_empty() && !query.get().trim().is_empty()).then(|| view! {
                <p class="session-empty">"No sessions match."</p>
            })}
            {move || (filtered.get().is_empty() && query.get().trim().is_empty()).then(|| view! {
                <p class="session-empty">"No sessions in this project."</p>
            })}
            {move || session_error.get().map(|message| view! {
                <p class="session-error" role="alert">{message}</p>
            })}
            <ul class="session-list">
                <For each=move || filtered.get() key=|session| session.id.clone() let:session>
                    <SessionRow id=session.id sessions=sessions refresh=refresh route=route />
                </For>
            </ul>
            <button type="button" class="button button-quiet" aria-expanded=move || show_deleted.get().to_string()
                on:click=move |_| {
                    let open = !show_deleted.get_untracked();
                    show_deleted.set(open);
                    if open { refresh_deleted(deleted, session_error); }
                }>
                "Deleted sessions"
            </button>
            <DeletedSessions deleted=deleted show_deleted=show_deleted refresh=refresh route=route session_error=session_error />
        </aside>
    }
}
