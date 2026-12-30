use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::JsCast;

use crate::{
    components::{catalog::Catalog, model_picker::ModelPicker},
    ipc,
    logic::effort::{self, EffortChoice},
    router::{Route, navigate},
};

const PERMISSIONS: [(&str, &str); 4] = [
    ("ask", "Default"),
    ("custom", "Custom"),
    ("allow", "Full Access"),
    ("deny", "No Tools"),
];

const SHELLS: [(&str, &str); 5] = [
    ("auto", "Auto"),
    ("pwsh", "PowerShell 7"),
    ("powershell", "Windows PowerShell"),
    ("cmd", "Command Prompt"),
    ("bash", "Bash"),
];

pub fn persist(
    settings: RwSignal<Option<ipc::Settings>>,
    project: RwSignal<Option<String>>,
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
    current.change_in(project.get_untracked().as_deref(), apply);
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
    stored: RwSignal<Option<ipc::Settings>>,
    settings: RwSignal<Option<ipc::Settings>>,
    project: RwSignal<Option<String>>,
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
    let advertised = Memo::new(move |_| {
        settings.with(|current| {
            let current = current.as_ref()?;
            models.with(|list| {
                list.iter()
                    .find(|model| model.provider == current.provider && model.id == current.model)
                    .map(|model| model.efforts.clone())
            })
        })
    });
    let choice = Memo::new(move |_| {
        let stored = settings.with(|current| {
            current
                .as_ref()
                .map_or_else(String::new, |settings| settings.effort.clone())
        });
        advertised.with(|list| effort::choose(&stored, list.as_deref()))
    });
    let has_effort =
        Memo::new(move |_| advertised.with(|list| effort::has_levels(list.as_deref())));
    Effect::new(move |_| {
        let Some(current) = settings.get() else {
            return;
        };
        let Some(efforts) = advertised.get() else {
            return;
        };
        let selected = if efforts.is_empty() {
            "none".to_owned()
        } else {
            effort::choose(&current.effort, Some(&efforts))
                .selected
                .to_owned()
        };
        if selected != current.effort {
            persist(stored, project, notice, move |settings| {
                settings.effort = selected;
            });
        }
    });
    let warning = NodeRef::<leptos::html::Dialog>::new();
    let skip_warning = RwSignal::new(false);
    let sandbox = RwSignal::new(true);
    let permission = move || {
        settings.with(|current| {
            current
                .as_ref()
                .map_or_else(String::new, |settings| settings.permission_mode.clone())
        })
    };
    let known_project = move || {
        let id = project.get();
        stored.with(|current| {
            current.as_ref().zip(id).is_some_and(|(settings, id)| {
                settings.projects.iter().any(|candidate| candidate.id == id)
            })
        })
    };
    let own_rules = move || {
        let id = project.get();
        stored.with(|current| {
            current
                .as_ref()
                .zip(id)
                .is_some_and(|(settings, id)| settings.project_rules.contains_key(&id))
        })
    };
    let plan_mode = move || {
        settings.with(|current| current.as_ref().is_some_and(|settings| settings.plan_mode))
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
    let elevated = move || {
        settings.with(|current| {
            current
                .as_ref()
                .is_some_and(|settings| settings.elevated_shell)
        })
    };
    view! {
        <div class="composer-toolbar">
            <ModelPicker
                settings=settings
                catalog=catalog
                on_select=Callback::new(move |(provider, model): (String, String)| {
                    let efforts = models.with(|list| {
                        list.iter()
                            .find(|entry| entry.provider == provider && entry.id == model)
                            .map(|entry| entry.efforts.clone())
                    });
                    persist(stored, project, notice, move |current| {
                        current.provider = provider;
                        current.model = model;
                        if let Some(efforts) = efforts {
                            current.effort = if efforts.is_empty() {
                                "none".to_owned()
                            } else {
                                effort::choose(&current.effort, Some(&efforts))
                                    .selected
                                    .to_owned()
                            };
                        }
                    });
                })
                on_open_settings=on_open_settings
            />
            {move || {
                has_effort
                    .get()
                    .then(|| {
                        view! {
                            <label class="toolbar-field">
                                <span>"Effort"</span>
                                <select
                                    prop:value=move || choice.get().selected
                                    on:change=move |event| {
                                        let value = event_target_value(&event);
                                        persist(stored, project, notice, move |current| current.effort = value);
                                    }
                                >
                                    {move || {
                                        let EffortChoice { options, selected } = choice.get();
                                        options
                                            .into_iter()
                                            .map(|(value, label)| {
                                                let chosen = value == selected;
                                                view! {
                                                    <option value=value selected=chosen>
                                                        {label}
                                                    </option>
                                                }
                                            })
                                            .collect_view()
                                    }}
                                </select>
                            </label>
                        }
                    })
            }}
            <label class="toolbar-field">
                <span>"Permissions"</span>
                <select
                    title="Default asks before changes. Custom uses your allowlist. Full Access skips routine approvals. No Tools disables tool calls."
                    prop:value=permission
                    prop:disabled=move || settings.with(Option::is_none)
                    on:change=move |event| {
                        let value = event_target_value(&event);
                        if value=="allow" && settings.with_untracked(|s|s.as_ref().is_none_or(|s|!s.skip_full_access_warning)){
                            if let Some(select)=event.target().and_then(|target|target.dyn_into::<web_sys::HtmlSelectElement>().ok()){
                                select.set_value(&permission());
                            }
                            skip_warning.set(false);
                            sandbox.set(true);
                            if warning.get_untracked().is_none_or(|dialog|dialog.show_modal().is_err()){
                                notice.set(Some("Could not open the Full Access confirmation. Permissions were not changed.".into()));
                            }
                            return;
                        }
                        persist(stored, project, notice, move |current| current.permission_mode = value);
                    }
                >
                    {PERMISSIONS
                        .into_iter()
                        .map(|(value, label)| view! { <option value=value>{label}</option> })
                        .collect_view()}
                </select>
            </label>
            <dialog node_ref=warning class="access-warning" aria-labelledby="access-title" aria-describedby="access-detail">
                <h2 id="access-title">"Enable Full Access?"</h2>
                <p id="access-detail">"Barry can change files, run commands and use connected tools without routine approvals. This can cause data loss or send data outside your project. Only use Full Access with projects you trust. Security checks, explicit restrictions and sandbox settings still apply."</p>
                <Show when=move || settings.with(|s| s.as_ref().is_some_and(|s| s.sandbox == "off"))>
                    <label><input type="checkbox" prop:checked=move || sandbox.get() on:change=move |event|sandbox.set(event_target_checked(&event))/>" Keep commands inside the project with the sandbox (recommended)"</label>
                </Show>
                <label><input type="checkbox" prop:checked=move || skip_warning.get() on:change=move |event|skip_warning.set(event_target_checked(&event))/>" Don’t show again"</label>
                <div class="access-actions">
                    <button class="button button-quiet" type="button" autofocus on:click=move |_|{if let Some(dialog)=warning.get_untracked(){dialog.close();}}>"Cancel"</button>
                    <button class="button button-primary" type="button" on:click=move |_|{
                        if let Some(dialog)=warning.get_untracked(){dialog.close();}
                        persist(stored,project,notice,move |current|{
                            current.permission_mode="allow".into();
                            current.skip_full_access_warning=skip_warning.get_untracked();
                            if sandbox.get_untracked() { current.sandbox="restricted".into(); }
                        });
                    }>"Enable Full Access"</button>
                </div>
            </dialog>
            <Show when=move || permission()=="custom">
                <button type="button" class="button button-quiet" on:click=move |_|on_open_settings.run(()) title="Configure Custom access in Tools and safety">
                    {move || settings.with(|s|format!("Custom rules ({})",s.as_ref().map_or(0,|s|s.custom_tool_rules.len())))}
                </button>
            </Show>
            <label
                class="toolbar-field toolbar-check"
                title="Plan mode: read and plan first; no file or command changes until you approve the plan"
            >
                <input
                    type="checkbox"
                    prop:checked=plan_mode
                    on:change=move |event| {
                        let value = event_target_checked(&event);
                        persist(stored, project, notice, move |current| current.plan_mode = value);
                    }
                />
                <span>"Plan"</span>
            </label>
            <Show when=known_project>
                <label
                    class="toolbar-field toolbar-check"
                    title="Keep the model, effort and permissions chosen here for this project only"
                >
                    <input
                        type="checkbox"
                        prop:checked=own_rules
                        on:change=move |event| {
                            let on = event_target_checked(&event);
                            let Some(id) = project.get_untracked() else {
                                return;
                            };
                            persist(stored, project, notice, move |current| {
                                if on {
                                    let rules = current.rules();
                                    current.project_rules.insert(id, rules);
                                } else {
                                    current.project_rules.remove(&id);
                                }
                            });
                        }
                    />
                    <span>"Own settings for this project"</span>
                </label>
            </Show>
            <details class="toolbar-more">
                <summary class="toolbar-more-summary">"More"</summary>
                <label class="toolbar-field">
                    <span>"Shell"</span>
                    <select
                        prop:value=shell
                        on:change=move |event| {
                            let value = event_target_value(&event);
                            persist(stored, project, notice, move |current| current.shell = value);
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
                            persist(stored, project, notice, move |current| current.auto_update = value);
                        }
                    />
                    <span>"Auto deps"</span>
                </label>
                <label class="toolbar-field toolbar-check" title="Run shell commands as administrator (needs gsudo or sudo)">
                    <input
                        type="checkbox"
                        prop:checked=elevated
                        on:change=move |event| {
                            let value = event_target_checked(&event);
                            persist(stored, project, notice, move |current| current.elevated_shell = value);
                        }
                    />
                    <span>"Admin"</span>
                </label>
            </details>
            {move || {
                tool_less()
                    .map(|_| {
                        view! {
                            <p class="toolbar-note" role="note">
                                "This model lacks native tool calls. Barry can use text calls in an open project when permissions allow."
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
                    if let Some(mut current) = settings.get_untracked() {
                        current.active_project = view.project;
                        settings.set(Some(current));
                    }
                    focus_composer();
                }
                Err(error) => {
                    report_warn!("project could not be changed: {}", error.message);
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
            <BranchPicker session=session project=project />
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

#[component]
fn BranchPicker(
    session: RwSignal<Option<String>>,
    project: RwSignal<Option<String>>,
) -> impl IntoView {
    let repo = RwSignal::new(None::<ipc::WorkspaceOverview>);
    Effect::new(move |_| {
        let current = project.get();
        let Some(id) = session.get().filter(|_| current.is_some()) else {
            repo.set(None);
            return;
        };
        spawn_local(async move {
            repo.set(ipc::workspace_overview(&id).await.ok());
        });
    });
    let switch = move |event| {
        let value = event_target_value(&event);
        let Some(id) = session.get_untracked() else {
            return;
        };
        spawn_local(async move {
            match ipc::workspace_checkout(&id, &value).await {
                Ok(data) => {
                    repo.set(Some(data));
                    focus_composer();
                }
                Err(error) => {
                    report_warn!("branch could not be switched: {}", error.message);
                    if let Ok(data) = ipc::workspace_overview(&id).await {
                        repo.set(None);
                        repo.set(Some(data));
                    }
                }
            }
        });
    };
    move || {
        repo.get()
            .filter(|data| data.github.is_some() && !data.branches.is_empty())
            .map(|data| {
                view! {
                    <span class="toolbar-label">"Branch"</span>
                    <select class="project-select" aria-label="Branch to work on" on:change=switch>
                        {data
                            .branches
                            .into_iter()
                            .map(|branch| {
                                view! {
                                    <option value=branch.name.clone() selected=branch.current>
                                        {branch.name.clone()}
                                    </option>
                                }
                            })
                            .collect_view()}
                    </select>
                }
            })
    }
}
