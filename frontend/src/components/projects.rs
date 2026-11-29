use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    router::{Route, navigate},
};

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
    let add = move |_| {
        spawn_local(async move {
            match ipc::project_pick().await {
                Ok(list) => {
                    projects.set(list);
                    if let Ok(loaded) = ipc::settings_get().await {
                        projects.set(loaded.projects.clone());
                        settings.set(Some(loaded.clone()));
                        if let (Some(open), Some(project)) =
                            (session.get_untracked(), loaded.active_project.clone())
                            && let Ok(view) = ipc::session_set_project(&open, Some(&project)).await
                        {
                            session_project.set(view.project.clone());
                        }
                    }
                }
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
                    on:click=move |_| navigate(route, Route::Root)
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
                    {
                        let id = project.id.clone();
                        let label = project.name.clone();
                        view! {
                            <li class="project-row">
                                <div class="project-about">
                                    <span class="project-name">{project.name.clone()}</span>
                                    <span class="project-path">{project.path.clone()}</span>
                                </div>
                                <button
                                    type="button"
                                    class="button button-quiet"
                                    aria-label=format!("Remove project {label}")
                                    on:click=move |_| {
                                        let id = id.clone();
                                        spawn_local(async move {
                                            match ipc::project_remove(&id).await {
                                                Ok(list) => {
                                                    projects.set(list);
                                                    reload();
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
                            </li>
                        }
                    }
                </For>
            </ul>
        </section>
    }
}
