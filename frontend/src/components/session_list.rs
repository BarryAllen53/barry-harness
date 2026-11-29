use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    router::{Route, navigate},
};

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
                    {
                        let id = session.id.clone();
                        let open = id.clone();
                        let active = id.clone();
                        let remove = id.clone();
                        let label = session.title.clone();
                        view! {
                            <li class="session-item">
                                <button
                                    type="button"
                                    class="session-row"
                                    class:active=move || matches!(route.get(), Route::Conversation(ref current) if *current == active)
                                    on:click=move |_| navigate(route, Route::Conversation(open.clone()))
                                >
                                    <span class="session-title">{session.title.clone()}</span>
                                </button>
                                <button
                                    type="button"
                                    class="session-remove"
                                    aria-label=format!("Delete session {label}")
                                    on:click=move |_| {
                                        let remove = remove.clone();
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
                            </li>
                        }
                    }
                </For>
            </ul>
        </aside>
    }
}
