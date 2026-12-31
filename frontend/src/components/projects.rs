use leptos::{prelude::*, task::spawn_local};

use crate::{
    ipc,
    router::{self, Route, navigate},
};

fn display_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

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
                    report_warn!("project could not be renamed: {}", error.message);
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
                        <span class="project-title">{name.get_value()}</span>
                        <span class="project-path">{display_path(&project.path)}</span>
                    </div>
                    <div class="project-actions">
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
                                            report_warn!(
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
                    </div>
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

fn folder_list(
    entries: Signal<Vec<ipc::FolderEntry>>,
    load: impl Fn(Option<String>) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    view! {
        <ul class="folder-picker-list">
            <For each=move || entries.get() key=|entry| entry.path.clone() let:entry>
                {
                    let path = entry.path.clone();
                    view! {
                        <li>
                            <button
                                type="button"
                                class="folder-picker-item"
                                on:click=move |_| load(Some(path.clone()))
                            >
                                <span class="folder-picker-name">{entry.name.clone()}</span>
                                <span class="folder-picker-hint">{entry.path.clone()}</span>
                            </button>
                        </li>
                    }
                }
            </For>
        </ul>
    }
}

#[component]
fn FolderPicker(
    listing: RwSignal<Option<ipc::FolderListing>>,
    folder_error: RwSignal<Option<String>>,
    browsing: RwSignal<bool>,
    choose: Callback<String>,
) -> impl IntoView {
    let load_folder = move |path: Option<String>| {
        spawn_local(async move {
            match ipc::fs_list(path.as_deref()).await {
                Ok(found) => {
                    folder_error.set(None);
                    listing.set(Some(found));
                }
                Err(error) => {
                    folder_error.set(Some(error.message));
                }
            }
        });
    };
    let places: Signal<Vec<ipc::FolderEntry>> = Signal::derive(move || {
        listing
            .with(|found| found.as_ref().map(|found| found.places.clone()))
            .unwrap_or_default()
    });
    let folders: Signal<Vec<ipc::FolderEntry>> = Signal::derive(move || {
        listing
            .with(|found| found.as_ref().map(|found| found.folders.clone()))
            .unwrap_or_default()
    });
    let current = move || {
        listing
            .with(|found| found.as_ref().map(|found| found.path.clone()))
            .unwrap_or_default()
    };
    let has_parent =
        move || listing.with(|found| found.as_ref().is_some_and(|found| found.parent.is_some()));
    let ready = move || listing.with(Option::is_some);
    let go_up = move |_| {
        let parent = listing.with(|found| found.as_ref().and_then(|found| found.parent.clone()));
        if let Some(parent) = parent {
            load_folder(Some(parent));
        }
    };
    let pick_here = move |_| {
        let path = current();
        if !path.is_empty() {
            choose.run(path);
        }
    };
    view! {
        <div class="folder-picker" role="dialog" aria-label="Choose a folder">
            <div class="folder-picker-bar">
                <button
                    type="button"
                    class="button button-quiet"
                    disabled=move || !has_parent()
                    on:click=go_up
                >
                    "Up"
                </button>
                <span class="folder-picker-path">{current}</span>
                <button
                    type="button"
                    class="button button-primary"
                    disabled=move || !ready()
                    on:click=pick_here
                >
                    "Use this folder"
                </button>
                <button
                    type="button"
                    class="button button-quiet"
                    on:click=move |_| browsing.set(false)
                >
                    "Cancel"
                </button>
            </div>
            {move || {
                folder_error
                    .get()
                    .map(|message| view! { <p class="folder-picker-error" role="alert">{message}</p> })
            }}
            <span class="folder-picker-label">"Places"</span>
            {folder_list(places, load_folder)}
            <span class="folder-picker-label">"Folders"</span>
            {folder_list(folders, load_folder)}
        </div>
    }
}

fn open_folder_browser(
    listing: RwSignal<Option<ipc::FolderListing>>,
    folder_error: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match ipc::fs_list(None).await {
            Ok(found) => {
                folder_error.set(None);
                listing.set(Some(found));
            }
            Err(error) => {
                folder_error.set(Some(error.message));
            }
        }
    });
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
                    report_warn!("settings could not be loaded: {}", error.message);
                }
            }
        });
    };
    let reload_callback = Callback::new(move |()| reload());
    let adopt = move |picked: ipc::ProjectEntry| {
        reload();
        if let Some(open) = session.get_untracked() {
            spawn_local(async move {
                match ipc::session_set_project(&open, Some(&picked.id)).await {
                    Ok(view) => session_project.set(view.project.clone()),
                    Err(error) => {
                        report_warn!("project could not be bound: {}", error.message);
                    }
                }
            });
        }
    };
    let browsing = RwSignal::new(false);
    let listing = RwSignal::new(None::<ipc::FolderListing>);
    let folder_error = RwSignal::new(None::<String>);
    let choose = Callback::new(move |path: String| {
        spawn_local(async move {
            match ipc::project_add_path(&path).await {
                Ok(picked) => {
                    browsing.set(false);
                    adopt(picked);
                }
                Err(error) => {
                    folder_error.set(Some(error.message));
                }
            }
        });
    });
    let add = move |_| {
        if ipc::remote_mode() {
            browsing.set(true);
            open_folder_browser(listing, folder_error);
            return;
        }
        spawn_local(async move {
            match ipc::project_pick().await {
                Ok(Some(picked)) => adopt(picked),
                Ok(None) => {}
                Err(error) => {
                    report_warn!("project could not be added: {}", error.message);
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
                "Choose a folder for each conversation. Removing a project won't delete its files."
            </p>
            <button type="button" class="button" on:click=add>
                "Add project"
            </button>
            <Show when=move || browsing.get()>
                <FolderPicker
                    listing=listing
                    folder_error=folder_error
                    browsing=browsing
                    choose=choose
                />
            </Show>
            <ul class="project-list">
                <For each=move || projects.get() key=|project| project.id.clone() let:project>
                    <ProjectRow project=project projects=projects reload=reload_callback />
                </For>
            </ul>
        </section>
    }
}
