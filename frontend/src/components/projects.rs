use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    router::{self, Route, navigate},
};

#[component]
fn ProjectRow(
    project: ipc::ProjectEntry,
    projects: RwSignal<Vec<ipc::ProjectEntry>>,
    reload: Callback<()>,
) -> impl IntoView {
    let id = StoredValue::new(project.id);
    let name = StoredValue::new(project.name.clone());
    let editing = RwSignal::new(false);
    let draft = RwSignal::new(project.name);
    let keep = move || {
        let id = id.get_value();
        let name = draft.get_untracked();
        spawn_local(async move {
            match ipc::project_rename(&id, &name).await {
                Ok(list) => {
                    projects.set(list);
                    editing.set(false);
                    reload.run(());
                }
                Err(error) => {
                    leptos::logging::warn!("project could not be renamed: {}", error.message);
                }
            }
        });
    };
    view! {
        <li class="project-row">
            <Show
                when=move || editing.get()
                fallback=move || view! {
                    <div class="project-about">
                        <span class="project-name">{name.get_value()}</span>
                        <span class="project-path">{project.path.clone()}</span>
                    </div>
                    <button
                        type="button"
                        class="button button-quiet"
                        aria-label=format!("Rename project {}", name.get_value())
                        on:click=move |_| {
                            draft.set(name.get_value());
                            editing.set(true);
                        }
                    >
                        "Rename"
                    </button>
                    <button
                        type="button"
                        class="button button-quiet"
                        aria-label=format!("Remove project {}", name.get_value())
                        on:click=move |_| {
                            let id = id.get_value();
                            spawn_local(async move {
                                match ipc::project_remove(&id).await {
                                    Ok(list) => {
                                        projects.set(list);
                                        reload.run(());
                                    }
                                    Err(error) => {
                                        leptos::logging::warn!(
                                            "project could not be removed: {}",
                                            error.message
                                        );
                                    }
                                }
                            });
                        }
                    >
                        "Remove"
                    </button>
                }
            >
                <div class="project-rename">
                    <input
                        class="input"
                        type="text"
                        aria-label="Project name"
                        prop:value=move || draft.get()
                        on:input=move |event| draft.set(event_target_value(&event))
                        on:keydown=move |event| {
                            match event.key().as_str() {
                                "Enter" => keep(),
                                "Escape" => editing.set(false),
                                _ => {}
                            }
                        }
                    />
                    <button type="button" class="button" on:click=move |_| keep()>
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
pub fn ProjectsView(
    settings: RwSignal<Option<ipc::Settings>>,
    projects: RwSignal<Vec<ipc::ProjectEntry>>,
    session: RwSignal<Option<String>>,
    session_project: RwSignal<Option<String>>,
    route: RwSignal<Route>,
) -> impl IntoView {
    let reload = move || {
        spawn_local(async move {
            match ipc::settings_get().await {
                Ok(loaded) => {
                    projects.set(loaded.projects.clone());
                    settings.set(Some(loaded));
                }
                Err(error) => {
                    leptos::logging::warn!("settings could not be loaded: {}", error.message);
                }
            }
        });
    };
    let reload_callback = Callback::new(move |()| reload());
    let add = move |_| {
        spawn_local(async move {
            match ipc::project_pick().await {
                Ok(Some(picked)) => {
                    reload();
                    if let Some(open) = session.get_untracked() {
                        match ipc::session_set_project(&open, Some(&picked.id)).await {
                            Ok(view) => session_project.set(view.project.clone()),
                            Err(error) => leptos::logging::warn!(
                                "project could not be bound: {}",
                                error.message
                            ),
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    leptos::logging::warn!("project could not be added: {}", error.message);
                }
            }
        });
    };
    view! {
        <section class="projects-screen" aria-label="Projects">
            <header class="screen-head">
                <h1 class="screen-title">"Projects"</h1>
                <button
                    type="button"
                    class="button button-quiet"
                    on:click=move |_| navigate(route, router::chat_route(session.get_untracked()))
                >
                    "Back to chat"
                </button>
            </header>
            <p class="screen-note">
                "A session works in one folder. Removing it from this list does not delete any file."
            </p>
            <button type="button" class="button" on:click=add>
                "Add project"
            </button>
            <ul class="project-list">
                <For each=move || projects.get() key=|project| project.id.clone() let:project>
                    <ProjectRow project=project projects=projects reload=reload_callback />
                </For>
            </ul>
        </section>
    }
}
