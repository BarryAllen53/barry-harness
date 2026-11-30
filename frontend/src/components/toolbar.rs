use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;

use crate::{
    components::{catalog::Catalog, model_picker::ModelPicker},
    ipc,
    router::{Route, navigate},
};

const ALL_EFFORTS: [(&str, &str); 5] = [
    ("none", "Off"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
];

const PERMISSIONS: [(&str, &str); 3] = [
    ("ask", "Ask first"),
    ("allow", "Allow tools"),
    ("deny", "No tools"),
];

const SHELLS: [(&str, &str); 5] = [
    ("auto", "Auto"),
    ("pwsh", "PowerShell 7"),
    ("powershell", "Windows PowerShell"),
    ("cmd", "Command Prompt"),
    ("bash", "Bash"),
];

fn persist(
    settings: RwSignal<Option<ipc::Settings>>,
    notice: RwSignal<Option<String>>,
    apply: impl FnOnce(&mut ipc::Settings),
) {
    let Some(previous) = settings.get_untracked() else {
        notice.set(Some(
            "The settings are still loading. Try again in a moment.".to_owned(),
        ));
        return;
    };
    let mut current = previous.clone();
    apply(&mut current);
    settings.set(Some(current.clone()));
    spawn_local(async move {
        match ipc::settings_set(&current, None).await {
            Ok(saved) => {
                notice.set(None);
                settings.set(Some(saved));
            }
            Err(error) => {
                if settings.get_untracked().as_ref() == Some(&current) {
                    settings.set(Some(previous));
                }
                notice.set(Some(format!("Not saved: {}", error.message)));
            }
        }
    });
}

#[component]
#[allow(clippy::too_many_lines)]
pub fn ComposerToolbar(
    settings: RwSignal<Option<ipc::Settings>>,
    catalog: Catalog,
    on_open_settings: Callback<()>,
) -> impl IntoView {
    let models = catalog.models;
    let notice = RwSignal::new(None::<String>);
    let tool_less = move || {
        let current = settings.get_untracked()?;
        let tools = models.with(|list| {
            list.iter()
                .find(|model| model.provider == current.provider && model.id == current.model)
                .and_then(|model| model.tools)
        });
        (tools == Some(false)).then(|| current.model.clone())
    };
    let effort = move || {
        settings.with(|current| {
            current
                .as_ref()
                .map_or_else(String::new, |settings| settings.effort.clone())
        })
    };
    let permission = move || {
        settings.with(|current| {
            current
                .as_ref()
                .map_or_else(String::new, |settings| settings.permission_mode.clone())
        })
    };
    let shell = move || {
        settings.with(|current| {
            current
                .as_ref()
                .map_or_else(|| "auto".to_owned(), |settings| settings.shell.clone())
        })
    };
    let auto_update = move || {
        settings.with(|current| {
            current
                .as_ref()
                .is_some_and(|settings| settings.auto_update)
        })
    };
    view! {
        <div class="composer-toolbar">
            <ModelPicker
                settings=settings
                catalog=catalog
                on_select=Callback::new(move |(provider, model): (String, String)| {
                    persist(settings, notice, move |current| {
                        current.provider = provider;
                        current.model = model;
                    });
                })
                on_open_settings=on_open_settings
            />
            <label class="toolbar-field">
                <span>"Effort"</span>
                <select
                    prop:value=effort
                    on:change=move |event| {
                        let value = event_target_value(&event);
                        persist(settings, notice, move |current| current.effort = value);
                    }
                >
                    {move || {
                        let allowed = models.with(|list| {
                            let current = settings.get_untracked();
                            current
                                .and_then(|settings| {
                                    list.iter()
                                        .find(|model| {
                                            model.provider == settings.provider
                                                && model.id == settings.model
                                        })
                                        .map(|model| model.efforts.clone())
                                })
                                .filter(|efforts| !efforts.is_empty())
                                .unwrap_or_else(|| {
                                    ALL_EFFORTS.iter().map(|(value, _)| (*value).to_owned()).collect()
                                })
                        });
                        ALL_EFFORTS
                            .into_iter()
                            .filter(|(value, _)| allowed.iter().any(|item| item == value))
                            .map(|(value, label)| view! { <option value=value>{label}</option> })
                            .collect_view()
                    }}
                </select>
            </label>
            <label class="toolbar-field">
                <span>"Permissions"</span>
                <select
                    prop:value=permission
                    prop:disabled=move || tool_less().is_some()
                    on:change=move |event| {
                        let value = event_target_value(&event);
                        persist(settings, notice, move |current| current.permission_mode = value);
                    }
                >
                    {PERMISSIONS
                        .into_iter()
                        .map(|(value, label)| view! { <option value=value>{label}</option> })
                        .collect_view()}
                </select>
            </label>
            <details class="toolbar-more">
                <summary class="toolbar-more-summary">"More"</summary>
                <label class="toolbar-field">
                    <span>"Shell"</span>
                    <select
                        prop:value=shell
                        on:change=move |event| {
                            let value = event_target_value(&event);
                            persist(settings, notice, move |current| current.shell = value);
                        }
                    >
                        {SHELLS
                            .into_iter()
                            .map(|(value, label)| view! { <option value=value>{label}</option> })
                            .collect_view()}
                    </select>
                </label>
                <label class="toolbar-field toolbar-check">
                    <input
                        type="checkbox"
                        prop:checked=auto_update
                        on:change=move |event| {
                            let value = event_target_checked(&event);
                            persist(settings, notice, move |current| current.auto_update = value);
                        }
                    />
                    <span>"Auto deps"</span>
                </label>
            </details>
            {move || {
                tool_less()
                    .map(|_| {
                        view! {
                            <p class="toolbar-note" role="note">
                                "This model cannot call tools, so Permissions stays off. Pick a model the catalog marks for tools to read or change the project's files."
                            </p>
                        }
                    })
            }}
            <p class="toolbar-notice" role="status">
                {move || notice.get().unwrap_or_default()}
            </p>
        </div>
    }
}

fn focus_composer() {
    if let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("composer-input"))
        && let Ok(input) = element.dyn_into::<web_sys::HtmlTextAreaElement>()
    {
        let _ = input.focus();
    }
}

#[component]
pub fn ProjectBar(
    settings: RwSignal<Option<ipc::Settings>>,
    projects: RwSignal<Vec<ipc::ProjectEntry>>,
    session: RwSignal<Option<String>>,
    project: RwSignal<Option<String>>,
    route: RwSignal<Route>,
) -> impl IntoView {
    let _ = settings;
    let name = move || {
        project
            .get()
            .and_then(|id| {
                projects
                    .get()
                    .into_iter()
                    .find(|candidate| candidate.id == id)
                    .map(|candidate| candidate.name)
            })
            .unwrap_or_else(|| "No project".to_owned())
    };
    let change = move |event| {
        let value = event_target_value(&event);
        let Some(id) = session.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let wanted = if value.is_empty() {
                None
            } else {
                Some(value.as_str())
            };
            match ipc::session_set_project(&id, wanted).await {
                Ok(view) => {
                    project.set(view.project.clone());
                    focus_composer();
                }
                Err(error) => {
                    leptos::logging::warn!("project could not be changed: {}", error.message);
                }
            }
        });
    };
    view! {
        <div class="project-bar" aria-label="Project">
            <span class="toolbar-label">"Project"</span>
            <span class="project-current">{name}</span>
            <select class="project-select" aria-label="Project for this session" on:change=change>
                <option value="" selected=move || project.get().is_none()>
                    "No project"
                </option>
                {move || {
                    projects
                        .get()
                        .into_iter()
                        .map(|candidate| {
                            let selected = project.get().as_deref() == Some(candidate.id.as_str());
                            view! {
                                <option value=candidate.id.clone() selected=selected>
                                    {candidate.name.clone()}
                                </option>
                            }
                        })
                        .collect_view()
                }}
            </select>
            <button
                type="button"
                class="button button-quiet"
                on:click=move |_| navigate(route, Route::Projects)
            >
                "Manage"
            </button>
        </div>
    }
}
